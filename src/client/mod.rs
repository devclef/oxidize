use crate::cache::DataCache;
use crate::config::Config;
use crate::models::label::{
    entry_matches, Label, LabelBudgetComposition, LabelCategoryPart, LabelTransaction,
    LabelTransactions, UnlabeledCategoriesReport,
};
use crate::models::summary::{
    budget_status, comparison_window_days, month_range, pct_change, project_full_month,
    shift_months, MonthBudget, MonthBudgetTotals, MonthCategory, MonthCurrency, MonthDaily,
    MonthSummary, MonthTopExpense, MonthTotals, MonthTrend,
};
use crate::models::{
    parse_amount, AccountArray, AvgCostBudget, AvgCostMode, AvgCostMonthlyPoint, AvgCostResponse,
    BudgetComparison, BudgetComparisonProjections, BudgetListResponse, BudgetPeriodLimit,
    CategoryListResponse, CategoryRead, ChartDataSet, ChartLine, Exclusions, MonthStats,
    ParentCategory, SankeyFlowData, SankeyFlowType, SankeyLink, SavedThisMonth, SimpleAccount,
    Subscription, SubscriptionGroup,
};
use chrono::{Datelike, Duration, NaiveDate, Utc};
use log::{debug, error, info};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION};
use std::sync::Arc;

/// Build the `Authorization: Bearer <token>` header value. A token that is
/// not a valid HTTP header value (control characters, newlines) is rejected
/// here as an error instead of panicking.
pub(crate) fn bearer_header(token: &str) -> Result<HeaderValue, String> {
    HeaderValue::from_str(&format!("Bearer {}", token))
        .map_err(|_| "Firefly token is not a valid HTTP header value".to_string())
}

/// Parse a date string from Firefly III into a NaiveDateTime.
/// Accepts ISO 8601 with any timezone offset (+HH:MM or +HHMM), 'Z', or plain date.
fn parse_tx_date(date_str: &str) -> Option<chrono::NaiveDateTime> {
    chrono::NaiveDateTime::parse_from_str(date_str, "%Y-%m-%dT%H:%M:%S%:z")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(date_str, "%Y-%m-%dT%H:%M:%S%#z"))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(date_str, "%Y-%m-%dT%H:%M:%SZ"))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(date_str, "%Y-%m-%dT%H:%M:%S%.3f%:z"))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(date_str, "%Y-%m-%dT%H:%M:%S%.3f%#z"))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(date_str, "%Y-%m-%dT%H:%M:%S%.3fZ"))
        .or_else(|_| {
            chrono::NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
                .map(|d| d.and_hms_opt(0, 0, 0).unwrap())
        })
        .ok()
}

/// Extract the (category_name, budget_name) of a journal entry for
/// exclusion matching. Budgets must be non-empty; "Unbudgeted" journals
/// are left to budget-name matching (i.e. they only match an explicit
/// "Unbudgeted" exclusion entry, which is never offered in the UI).
pub(crate) fn journal_exclusion_names(journal: &serde_json::Value) -> (Option<&str>, Option<&str>) {
    let category = journal.get("category_name").and_then(|c| c.as_str());
    let budget = journal
        .get("budget_name")
        .and_then(|b| b.as_str())
        .filter(|b| !b.is_empty());
    (category, budget)
}

/// Returns true when the journal entry should be dropped from aggregation
/// because its category or budget is excluded.
fn journal_is_excluded(exclusions: &Exclusions, journal: &serde_json::Value) -> bool {
    let (category, budget) = journal_exclusion_names(journal);
    exclusions.is_journal_excluded(category, budget)
}

/// Determines whether a journal entry counts as "spent" from the perspective
/// of the selected accounts.
///
/// - Withdrawals: always spent
/// - Transfers: spent only when source is in selected accounts and dest is NOT
///   (money leaving the selected set). If no accounts selected, all transfers count.
/// - Deposits and other types: never spent.
fn is_journal_spent(
    journal: &serde_json::Value,
    selected_ids: &std::collections::HashSet<String>,
) -> bool {
    let journal_type = journal.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let source_id = journal
        .get("source_id")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let dest_id = journal
        .get("destination_id")
        .and_then(|d| d.as_str())
        .unwrap_or("");

    match journal_type {
        "withdrawal" => true,
        "transfer" => {
            if selected_ids.is_empty() {
                !source_id.is_empty()
            } else {
                selected_ids.contains(source_id) && !selected_ids.contains(dest_id)
            }
        }
        _ => false,
    }
}

/// Whether a journal entry counts as EARNED from the perspective of the
/// selected accounts. Mirrors the earned classification used by
/// `get_earned_spent` (kept in one place so every feature agrees).
///
/// - Deposits: earned when the source is outside the selection (or nothing
///   is selected).
/// - Transfers: earned only when money enters the selected set from outside.
/// - Withdrawals: never earned.
pub(crate) fn journal_counts_earned(
    journal: &serde_json::Value,
    selected_ids: &std::collections::HashSet<String>,
) -> bool {
    let journal_type = journal.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let source_id = journal
        .get("source_id")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let dest_id = journal
        .get("destination_id")
        .and_then(|d| d.as_str())
        .unwrap_or("");

    match journal_type {
        "deposit" => !selected_ids.contains(source_id) || selected_ids.is_empty(),
        "transfer" => {
            selected_ids.contains(dest_id)
                && (!selected_ids.contains(source_id) || selected_ids.is_empty())
        }
        _ => false,
    }
}

/// Whether a journal entry counts as SPENT from the perspective of the
/// selected accounts. Mirrors the spent classification used by
/// `get_earned_spent` (kept in one place so every feature agrees).
///
/// - Withdrawals: spent when the destination is outside the selection (or
///   nothing is selected).
/// - Transfers: spent only when money leaves the selected set for outside.
/// - Deposits: never spent.
pub(crate) fn journal_counts_spent(
    journal: &serde_json::Value,
    selected_ids: &std::collections::HashSet<String>,
) -> bool {
    let journal_type = journal.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let source_id = journal
        .get("source_id")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let dest_id = journal
        .get("destination_id")
        .and_then(|d| d.as_str())
        .unwrap_or("");

    match journal_type {
        "withdrawal" => !selected_ids.contains(dest_id) || selected_ids.is_empty(),
        "transfer" => {
            selected_ids.contains(source_id)
                && (!selected_ids.contains(dest_id) || selected_ids.is_empty())
        }
        _ => false,
    }
}

/// Whether an account type string belongs to the liability family.
///
/// Firefly III v5 and earlier report liability accounts (credit cards,
/// loans, debts, mortgages) with type "liability". Firefly III v6 renamed
/// the family: the same accounts are reported as "liabilities" (plural)
/// while `?type=liability` / `?type=liabilities` remain valid filters that
/// select them. The two spellings must be treated as the same family so
/// account lists and type-based classification work against both versions.
fn is_liability_family(account_type: &str) -> bool {
    matches!(
        account_type.to_ascii_lowercase().as_str(),
        "liability" | "liabilities"
    )
}

pub struct FireflyClient {
    client: reqwest::Client,
    config: Config,
    cache: Arc<DataCache>,
}

impl FireflyClient {
    pub fn new(config: Config) -> Result<Self, String> {
        let ttl = config.cache_ttl;
        let cache_config = config.clone();
        Self::with_cache(cache_config, DataCache::new(ttl))
    }

    pub fn with_cache(config: Config, cache: DataCache) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .user_agent("Oxidize/0.1.0")
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(config.firefly_timeout))
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self {
            client,
            config,
            cache: Arc::new(cache),
        })
    }

    /// The Firefly III base URL in effect: the value saved on the
    /// /settings page overrides the env var from startup.
    fn base_url(&self) -> String {
        Config::effective(&self.config)
            .firefly_url
            .as_str()
            .to_string()
    }

    /// The access token in effect: the value saved on the /settings page
    /// overrides the env var from startup.
    fn token(&self) -> String {
        Config::effective(&self.config).firefly_token
    }

    /// Check whether Firefly III at `url` answers and accepts `token`.
    /// Used by the settings page "Test connection" button.
    pub async fn test_connection(url: &str, token: &str) -> Result<(), String> {
        let request = reqwest::Client::builder()
            .user_agent("Oxidize/0.1.0")
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| e.to_string())?
            .get(format!("{}/v1/accounts?limit=1", url));

        let response = if token.is_empty() {
            request.send().await
        } else {
            request
                .header(AUTHORIZATION, bearer_header(token)?)
                .send()
                .await
        };

        let response =
            response.map_err(|e| format!("Could not reach Firefly III at {}: {}", url, e))?;
        let status = response.status();
        if status.is_success() {
            Ok(())
        } else {
            let hint = match status.as_u16() {
                401 => " — the access token was rejected, check it in Firefly III",
                403 => " — the token may lack permissions",
                _ => "",
            };
            Err(format!(
                "Firefly III answered with status {}{}",
                status, hint
            ))
        }
    }

    pub fn clear_cache(&self) {
        self.cache.clear_all();
        info!("Cache cleared");
    }

    /// Test-only: drop the in-memory transaction chunk cache without
    /// touching the other caches, so a test can force a refetch of raw
    /// transactions while keeping cached summaries in place.
    #[doc(hidden)]
    pub fn clear_transaction_chunk_cache_for_test(&self) {
        self.cache.clear_transaction_chunks();
    }

    /// Test-only: the number of in-flight transaction chunk downloads
    /// (R2.1). Every download removes its in-flight entry when it ends,
    /// so this must read 0 after every fetch has settled.
    #[doc(hidden)]
    pub fn transaction_in_flight_count_for_test(&self) -> usize {
        self.cache.transaction_in_flight_count_for_test()
    }

    pub fn clear_accounts_cache(&self) {
        self.cache.clear_accounts();
        info!("Accounts cache cleared");
    }

    pub fn clear_balance_history_cache(&self) {
        self.cache.clear_balance_history();
        info!("Balance history cache cleared");
    }

    pub fn clear_budget_spent_cache(&self) {
        self.cache.clear_budget_spent();
        info!("Budget spent cache cleared");
    }

    pub fn clear_earned_spent_cache(&self) {
        self.cache.clear_earned_spent();
        info!("Earned/spent cache cleared");
    }

    pub fn clear_expenses_category_cache(&self) {
        self.cache.clear_expenses_by_category();
        info!("Expenses by category cache cleared");
    }

    pub fn clear_net_worth_cache(&self) {
        self.cache.clear_net_worth();
        info!("Net worth cache cleared");
    }

    pub fn clear_subcategory_spend_cache(&self) {
        self.cache.clear_subcategory_spend();
        info!("Subcategory spend cache cleared");
    }

    pub fn clear_card_paydown_cache(&self) {
        self.cache.clear_card_paydown();
        info!("Card paydown cache cleared");
    }

    pub fn clear_budget_spent_history_cache(&self) {
        self.cache.clear_budget_spent_history();
        info!("Budget spent history cache cleared");
    }

    pub fn clear_budget_limit_cache(&self) {
        self.cache.clear_budget_limit();
        info!("Budget limit cache cleared");
    }

    pub fn clear_reimbursement_cache(&self) {
        self.cache.clear_reimbursement_summary();
        info!("Reimbursement summary cache cleared");
    }

    pub fn clear_categories_cache(&self) {
        self.cache.clear_categories();
        info!("Categories cache cleared");
    }

    /// Clear the subscription (list / groups / spend) caches.
    pub fn clear_subscription_cache(&self) {
        self.cache.clear_subscription_list();
        self.cache.clear_subscription_groups();
        self.cache.clear_subscription_spend();
        info!("Subscription cache cleared");
    }

    pub fn clear_budget_breakdown_cache(&self) {
        self.cache.clear_budget_breakdown();
        info!("Budget breakdown cache cleared");
    }

    /// Analyze credit card paydown activity for the given card accounts.
    /// Returns monthly breakdown of payments (transfers from other asset accounts
    /// into the card, i.e. debt-reducing) and spending (flows from the card to
    /// expense/revenue accounts, i.e. debt-increasing), along with monthly ending
    /// balances and summary stats. Interest is not tracked: it cannot be reliably
    /// derived from the transaction data, and interest transactions surface as spending.
    ///
    /// When `debug` is true, bypasses caching and includes raw data in the response
    /// (account types, classified transactions, balance points) for troubleshooting.
    pub async fn get_card_paydown(
        &self,
        account_ids: Vec<String>,
        start_date: Option<String>,
        end_date: Option<String>,
        debug: bool,
    ) -> Result<serde_json::Value, String> {
        if account_ids.is_empty() {
            return Err("No card accounts specified".to_string());
        }

        // Check cache (skip when in debug mode)
        if !debug {
            if let Some(cached) =
                self.cache
                    .get_card_paydown(&account_ids, start_date.clone(), end_date.clone())
            {
                debug!("Cache hit for card paydown");
                return serde_json::from_str(&cached)
                    .map_err(|e| format!("Failed to deserialize cached card paydown: {}", e));
            }
        }

        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let start_naive =
            chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d").map_err(|e| e.to_string())?;
        let end_naive =
            chrono::NaiveDate::parse_from_str(&end, "%Y-%m-%d").map_err(|e| e.to_string())?;

        // Fetch all transactions involving the selected accounts
        let transactions = self
            .fetch_all_transactions(&start, &end, Some(&account_ids), None, None)
            .await?;

        // Fetch account types (and current balances) to classify journal direction.
        // Firefly III's /v1/accounts defaults to asset-only without a type filter,
        // so we must explicitly fetch each account type.
        let mut account_types: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let mut account_current_balances: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        for atype in &[
            "asset",
            "expense",
            "revenue",
            "liability",
            "liabilities",
            "cash",
            "loan",
        ] {
            if let Ok(accounts) = self.get_accounts(Some(atype.to_string())).await {
                for a in accounts {
                    account_types.insert(a.id.clone(), a.account_type);
                    if let Ok(bal) = a.balance.parse::<f64>() {
                        account_current_balances.insert(a.id.clone(), bal);
                    }
                }
            }
        }

        // Generate all month keys in range for completeness
        let mut all_months: Vec<String> = Vec::new();
        let mut current = start_naive;
        while current <= end_naive {
            all_months.push(current.format("%Y-%m").to_string());
            // Move to next month
            let next_month = if current.month() == 12 {
                current
                    .with_year(current.year() + 1)
                    .unwrap()
                    .with_month(1)
                    .unwrap()
            } else {
                current.with_month(current.month() + 1).unwrap()
            };
            current = next_month;
        }

        // Fetch balance history — start one month earlier so the first month
        // in the range has a baseline balance point.
        let balance_start = if start_naive.month() == 1 {
            start_naive
                .with_year(start_naive.year() - 1)
                .unwrap()
                .with_month(12)
                .unwrap()
        } else {
            start_naive.with_month(start_naive.month() - 1).unwrap()
        };
        let balance_start_str = balance_start.format("%Y-%m-%d").to_string();

        // Fetch per-account balance charts.
        // Credit cards in Firefly III are asset accounts with NEGATIVE balances.
        // We need per-account data to identify which of the requested accounts
        // are the actual cards (negative = debt) vs funding accounts like
        // checking (positive = funds).
        let per_account_balances: std::collections::HashMap<
            String,
            std::collections::HashMap<String, f64>,
        > = {
            let mut map = std::collections::HashMap::new();
            for id in &account_ids {
                if let Ok(acc_balances) = self
                    .fetch_card_balances(std::slice::from_ref(id), &balance_start_str, &end)
                    .await
                {
                    map.insert(id.clone(), acc_balances);
                }
            }
            map
        };

        // Identify the actual card accounts among the requested ones.
        // A card is a liability-type account, or an account with a negative
        // balance (current, or latest historical). Funding accounts such as
        // checking have positive balances and must NOT be treated as cards:
        // transfers from them into a card are payments, not card-to-card moves.
        let card_accounts: std::collections::HashSet<String> = {
            let mut set = std::collections::HashSet::new();
            for id in &account_ids {
                let is_liability = account_types
                    .get(id)
                    .map(|t| is_liability_family(t))
                    .unwrap_or(false);
                let current_negative = account_current_balances
                    .get(id)
                    .map(|b| *b < 0.0)
                    .unwrap_or(false);
                let history_negative = per_account_balances
                    .get(id)
                    .and_then(|bal_map| bal_map.iter().max_by_key(|(m, _)| m.as_str()))
                    .map(|(_, bal)| *bal < 0.0)
                    .unwrap_or(false);
                if is_liability || current_negative || history_negative {
                    set.insert(id.clone());
                }
            }
            // Fallback: if no signal identified any card (e.g. the balance
            // APIs failed), treat every requested account as a card.
            if set.is_empty() {
                account_ids.iter().cloned().collect()
            } else {
                set
            }
        };

        // Build card-only balance map (sum of card accounts = debt; negative = owed).
        // This excludes checking/savings accounts that would contaminate the line.
        let card_balances: std::collections::HashMap<String, f64> = {
            let mut combined = std::collections::HashMap::new();
            for (id, bal_map) in &per_account_balances {
                if card_accounts.contains(id) {
                    for (month, bal) in bal_map {
                        *combined.entry(month.clone()).or_insert(0.0) += bal;
                    }
                }
            }
            combined
        };

        // Debug: collect raw classification details
        let mut debug_classifications: Vec<serde_json::Value> = Vec::new();

        // Classify journals by direction:
        // - Payment: transfer from another ASSET account into the card
        //   (reduces the card's negative balance).
        // - Spending: flow from the card to an expense/revenue account
        //   (increases the card's negative balance).
        // Firefly III returns both sides of an asset<->asset transfer, so
        // each transfer is counted exactly once, on the side touching a card.
        // Interest is NOT tracked: it cannot be reliably derived from the
        // transaction data, and interest transactions surface as spending.
        let mut monthly_payments: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new(); // month -> payments
        let mut monthly_spending: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new(); // month -> spending
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for tx in &transactions {
            let Some(journals) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            else {
                continue;
            };

            for journal in journals {
                let journal_type = journal.get("type").and_then(|t| t.as_str()).unwrap_or("");
                let source_id = journal
                    .get("source_id")
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                let dest_id = journal
                    .get("destination_id")
                    .and_then(|d| d.as_str())
                    .unwrap_or("");
                let amount_str = journal
                    .get("amount")
                    .and_then(|a| a.as_str())
                    .unwrap_or("0");
                let amount = amount_str.parse::<f64>().unwrap_or(0.0);
                let date_str = journal.get("date").and_then(|d| d.as_str()).unwrap_or("");
                let description = journal
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or("");

                // Extract month key (YYYY-MM)
                let month_key = if date_str.len() >= 7 {
                    &date_str[..7]
                } else {
                    continue;
                };

                // Get currency info from first valid journal
                if currency_symbol.is_none() {
                    currency_symbol = journal
                        .get("currency_symbol")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                    currency_code = journal
                        .get("currency_code")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                }

                let source_is_card = card_accounts.contains(source_id);
                let dest_is_card = card_accounts.contains(dest_id);
                let source_type = account_types.get(source_id).map(|s| s.as_str());
                let dest_type = account_types.get(dest_id).map(|s| s.as_str());

                let classification = if source_is_card && dest_is_card {
                    // Money moving between the user's own cards does not
                    // change total card debt.
                    "skip(card-to-card)"
                } else if dest_is_card {
                    // Money flowing INTO the card. A payment only when it
                    // comes from another asset account (e.g. checking -> card).
                    // A revenue source is the reverse side of a card purchase
                    // routed through a revenue destination, not a payment.
                    if source_type == Some("asset") {
                        *monthly_payments.entry(month_key.to_string()).or_insert(0.0) += amount;
                        "payment(into card from asset)"
                    } else {
                        "skip(into card from non-asset)"
                    }
                } else if source_is_card {
                    // Money flowing OUT of the card.
                    match journal_type {
                        "withdrawal" => {
                            // Card purchase: card -> expense account.
                            *monthly_spending.entry(month_key.to_string()).or_insert(0.0) += amount;
                            "spending(withdrawal)"
                        }
                        "transfer" => match dest_type {
                            Some("expense") | Some("revenue") => {
                                // Card purchase routed through an
                                // expense/revenue destination.
                                *monthly_spending.entry(month_key.to_string()).or_insert(0.0) +=
                                    amount;
                                "spending(transfer to non-asset)"
                            }
                            _ => {
                                // Reverse side of a payment into the card
                                // (asset -> card); counted on the other
                                // journal of the same transaction.
                                "skip(payment reverse side)"
                            }
                        },
                        _ => "skip(unknown_type)",
                    }
                } else {
                    "skip(no card involved)"
                };

                if debug {
                    debug_classifications.push(serde_json::json!({
                        "tx_id": tx.get("id").and_then(|i| i.as_str()).unwrap_or(""),
                        "date": date_str,
                        "month": month_key,
                        "type": journal_type,
                        "amount": amount,
                        "source_id": source_id,
                        "dest_id": dest_id,
                        "source_type": source_type.unwrap_or("unknown"),
                        "dest_type": dest_type.unwrap_or("unknown"),
                        "description": description,
                        "classified_as": classification,
                    }));
                }
            }
        }

        // Build monthly activity from transaction classification.
        // net_paydown = payments - spending (positive = debt reduced).
        // Balance comes from card-only chart data (negative = debt owed).
        let mut monthly_activity: Vec<serde_json::Value> = Vec::new();
        let mut total_payments = 0.0;
        let mut total_spending = 0.0;
        let mut months_with_activity = 0;
        let mut total_net_paydown = 0.0;

        for month in &all_months {
            let payments = *monthly_payments.entry(month.clone()).or_insert(0.0);
            let spending = *monthly_spending.entry(month.clone()).or_insert(0.0);

            // Get card ending balance from per-account chart data (negative = debt)
            let balance = card_balances.get(month).copied().unwrap_or(0.0);

            // Payments reduce the card's negative balance, spending increases it.
            let net_paydown = payments - spending;

            if payments > 0.01 || spending > 0.01 {
                months_with_activity += 1;
                total_payments += payments;
                total_spending += spending;
                total_net_paydown += net_paydown;
            }

            monthly_activity.push(serde_json::json!({
                "month": month,
                "payments": payments,
                "spending": spending,
                "net_paydown": net_paydown,
                "balance": balance,
            }));
        }

        // Calculate avg monthly net paydown (only for months with activity)
        let avg_monthly = if months_with_activity > 0 {
            total_net_paydown / months_with_activity as f64
        } else {
            0.0
        };

        // Find best month
        let best_month = monthly_activity
            .iter()
            .filter_map(|m| {
                let net = m.get("net_paydown").and_then(|n| n.as_f64())?;
                if net > 0.0 {
                    Some((m.get("month").unwrap().as_str().unwrap(), net))
                } else {
                    None
                }
            })
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(m, n)| serde_json::json!({ "month": m, "net_paydown": n }));

        // Project payoff: months until balance reaches 0 at current avg paydown rate.
        // Card balances are negative (debt owed), so we check last_balance < 0.
        let last_balance = monthly_activity
            .last()
            .and_then(|m| m.get("balance").and_then(|b| b.as_f64()))
            .unwrap_or(0.0);
        let projected_months = if avg_monthly > 0.0 && last_balance < 0.0 {
            Some((last_balance.abs() / avg_monthly).ceil() as i32)
        } else {
            None
        };

        let mut result = serde_json::json!({
            "monthly_activity": monthly_activity,
            "summary": {
                "total_payments": total_payments,
                "total_spending": total_spending,
                "total_net_paydown": total_net_paydown,
                "avg_monthly_paydown": avg_monthly,
                "current_balance": last_balance,
                "projected_payoff_months": projected_months,
                "best_month": best_month,
                "currency_symbol": currency_symbol,
                "currency_code": currency_code,
            }
        });

        // Attach debug data when requested
        if debug {
            let debug_balances: Vec<serde_json::Value> = per_account_balances
                .iter()
                .flat_map(|(acc_id, bal_map)| {
                    bal_map.iter().map(move |(k, v)| {
                        serde_json::json!({ "month": k, "balance": v, "account": acc_id })
                    })
                })
                .collect();
            let debug_card_balances: Vec<serde_json::Value> = card_balances
                .iter()
                .map(|(k, v)| serde_json::json!({ "month": k, "balance": v }))
                .collect::<Vec<_>>();
            let debug_card_ids: Vec<String> = card_accounts.iter().map(|s| s.to_string()).collect();

            let debug_account_types: Vec<serde_json::Value> = account_types
                .iter()
                .map(|(id, t)| serde_json::json!({ "id": id, "type": t }))
                .collect();

            result["debug"] = serde_json::json!({
                "params": {
                    "start": &start,
                    "end": &end,
                    "card_ids": account_ids,
                },
                "accounts_fetched": debug_account_types,
                "detected_card_accounts": debug_card_ids,
                "transactions_total": transactions.len(),
                "classifications": debug_classifications,
                "balances_per_account": debug_balances,
                "balances_card_only": debug_card_balances,
                "balance_fetch_url": format!(
                    "{}/v1/chart/account/overview?start={}&end={}&period=1M{}",
                    self.base_url(),
                    balance_start_str,
                    end,
                    account_ids.iter().map(|id| format!("&accounts[]={}", id)).collect::<String>()
                ),
            });
        } else {
            // Cache only non-debug results
            if let Ok(json) = serde_json::to_string(&result) {
                self.cache
                    .set_card_paydown(&account_ids, Some(start), Some(end), json);
            }
        }

        Ok(result)
    }

    /// Fetch monthly ending balances for card accounts.
    /// Returns a HashMap of month key (YYYY-MM) -> total balance across all cards.
    async fn fetch_card_balances(
        &self,
        account_ids: &[String],
        start: &str,
        end: &str,
    ) -> Result<std::collections::HashMap<String, f64>, String> {
        // Fetch balance history with monthly period for specific card accounts
        let mut query_params = vec![
            ("start".to_string(), start.to_string()),
            ("end".to_string(), end.to_string()),
            ("period".to_string(), "1M".to_string()),
        ];

        for id in account_ids {
            query_params.push(("accounts[]".to_string(), id.clone()));
        }

        let url = format!("{}/v1/chart/account/overview", self.base_url());
        let response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&query_params)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_success() {
            debug!("Balance history fetch failed: {}", response.status());
            return Ok(std::collections::HashMap::new());
        }

        let chart_line: ChartLine = response.json().await.map_err(|e| e.to_string())?;

        // Aggregate balances by month across all card datasets
        let mut monthly_balances: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();

        for dataset in &chart_line {
            for (date, value) in parse_chart_entries(&dataset.entries) {
                // Extract YYYY-MM from date string (handles "2026-01-31", "2026-01-31T00:00:00+00:00", etc.)
                let date_part = date.split('T').next().unwrap_or(&date);
                let month_key = if date_part.len() >= 7 {
                    &date_part[..7]
                } else {
                    continue;
                };
                *monthly_balances.entry(month_key.to_string()).or_insert(0.0) += value;
            }
        }

        Ok(monthly_balances)
    }

    pub async fn get_accounts(
        &self,
        type_filter: Option<String>,
    ) -> Result<Vec<SimpleAccount>, String> {
        let type_filter = if type_filter.as_deref() == Some("all") {
            None
        } else {
            type_filter
        };

        if let Some(cached_json) = self.cache.get_accounts(type_filter.clone()) {
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached accounts: {}", e));
        }

        let headers = self.get_headers()?;
        let mut url = format!("{}/v1/accounts", self.base_url());
        if let Some(ref t) = type_filter {
            url = format!("{}?type={}", url, t);
        }

        let response = self
            .client
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            error!("API request failed with status: {}. Body: {}", status, body);
            return Err(format!("API request failed with status: {}", status));
        }

        let account_array: AccountArray = response.json().await.map_err(|e| e.to_string())?;
        let simple_accounts = Self::map_account_array(account_array, &type_filter);

        if let Ok(json) = serde_json::to_string(&simple_accounts) {
            self.cache.set_accounts(type_filter, json);
        }

        Ok(simple_accounts)
    }

    /// Map a raw Firefly III account list to `SimpleAccount`s, applying the
    /// optional type filter client-side. The filter is reapplied even when the
    /// API was asked for a type, to ensure correct results when the API doesn't
    /// honor the type filter (e.g., mock servers, some Firefly III versions).
    /// The liability family is matched across Firefly III versions, where the
    /// type string changed from "liability" to "liabilities".
    fn map_account_array(
        account_array: AccountArray,
        type_filter: &Option<String>,
    ) -> Vec<SimpleAccount> {
        account_array
            .data
            .into_iter()
            .map(|a| {
                let attrs = a.attributes;
                SimpleAccount {
                    id: a.id,
                    name: attrs.name,
                    balance: attrs.current_balance,
                    currency: attrs.currency_symbol,
                    account_type: attrs.account_type,
                    iban: attrs.iban,
                    account_number: attrs.account_number,
                    currency_code: attrs.currency_code,
                    include_net_worth: attrs.include_net_worth,
                    liability_type: attrs.liability_type,
                    notes: attrs.notes,
                    created_at: attrs.created_at,
                    updated_at: attrs.updated_at,
                }
            })
            .filter(|a| match type_filter.as_deref() {
                Some(t) => {
                    a.account_type == t
                        || (is_liability_family(&a.account_type) && is_liability_family(t))
                }
                None => true,
            })
            .collect()
    }

    /// Fetch every account from Firefly III, optionally restricted to one type.
    ///
    /// `get_accounts` only reads the first page, which is fine for the UI
    /// picker but wrong for an export: Firefly III paginates list endpoints
    /// with `limit` + 1-based `page` (default 50 per page, 100 max), so a
    /// single request only ever returned the first page of accounts. Loop
    /// over pages with `limit=100` until one comes back short/empty so every
    /// account is fetched.
    pub async fn get_all_accounts(
        &self,
        type_filter: Option<String>,
    ) -> Result<Vec<SimpleAccount>, String> {
        let type_filter = if type_filter.as_deref() == Some("all") {
            None
        } else {
            type_filter
        };

        let url = format!("{}/v1/accounts", self.base_url());
        const PAGE_SIZE: usize = 100;
        // Safety cap: 1000 pages x 100 = 100k accounts, far beyond any
        // realistic user. Guards against a misbehaving upstream that keeps
        // returning full pages instead of ending with a short one.
        const MAX_PAGES: usize = 1000;

        let mut accounts: Vec<SimpleAccount> = Vec::new();
        let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut exhausted = false;
        for page in 1..=MAX_PAGES {
            let mut params: Vec<(&str, String)> =
                vec![("limit", PAGE_SIZE.to_string()), ("page", page.to_string())];
            if let Some(ref t) = type_filter {
                params.push(("type", t.clone()));
            }

            let response = self
                .client
                .get(&url)
                .headers(self.get_headers()?)
                .query(&params)
                .send()
                .await
                .map_err(|e| e.to_string())?;

            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                error!("API request failed with status: {}. Body: {}", status, body);
                return Err(format!("API request failed with status: {}", status));
            }

            let account_array: AccountArray = response.json().await.map_err(|e| e.to_string())?;
            let batch = Self::map_account_array(account_array, &type_filter);
            let batch_len = batch.len();
            // Deduplicate by id: pages may overlap if accounts change between
            // requests mid-pagination.
            let fresh = batch
                .into_iter()
                .filter(|a| seen_ids.insert(a.id.clone()))
                .collect::<Vec<_>>();
            if batch_len < PAGE_SIZE {
                exhausted = true;
            }
            accounts.extend(fresh);
            if exhausted {
                break;
            }
        }
        if !exhausted {
            return Err(format!(
                "Failed to fetch all accounts: still receiving full pages after {} requests",
                MAX_PAGES
            ));
        }

        Ok(accounts)
    }

    pub async fn get_balance_history(
        &self,
        account_ids: Option<Vec<String>>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
    ) -> Result<ChartLine, String> {
        if let Some(cached_json) = self.cache.get_balance_history(
            account_ids.clone(),
            start_date.clone(),
            end_date.clone(),
            period.clone(),
        ) {
            debug!("Cache hit for balance history");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached balance history: {}", e));
        }

        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            (Utc::now() - Duration::days(30))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1D".to_string());

        // Firefly III doesn't support quarterly periods, so map 1Q -> 1M and aggregate locally
        let api_period = if period_val == "1Q" {
            "1M"
        } else {
            &period_val
        };

        let mut query_params = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
            ("period".to_string(), api_period.to_string()),
        ];

        if let Some(ref ids) = account_ids {
            if !ids.is_empty() {
                for id in ids {
                    query_params.push(("accounts[]".to_string(), id.clone()));
                }
            } else {
                query_params.push(("preselected".to_string(), "assets".to_string()));
            }
        } else {
            query_params.push(("preselected".to_string(), "assets".to_string()));
        }

        let url = format!("{}/v1/chart/account/overview", self.base_url());
        let response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&query_params)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_success() {
            return Err(format!(
                "API request failed with status: {}",
                response.status()
            ));
        }

        let chart_line: ChartLine = response.json().await.map_err(|e| e.to_string())?;

        let chart_line = if period_val == "1Q" {
            aggregate_monthly_to_quarterly(chart_line)
        } else {
            chart_line
        };

        if let Ok(json) = serde_json::to_string(&chart_line) {
            self.cache.set_balance_history(
                account_ids,
                Some(start),
                Some(end),
                Some(period_val),
                json,
            );
        }

        Ok(chart_line)
    }

    pub async fn get_earned_spent(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        excluded_account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        // Check cache first
        if let Some(cached_json) = self.cache.get_earned_spent(
            start_date.clone(),
            end_date.clone(),
            period.clone(),
            account_ids.clone(),
            excluded_account_ids.clone(),
            exclusions,
        ) {
            debug!("Cache hit for earned/spent");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached earned/spent: {}", e));
        }

        let result = self
            .get_earned_spent_with_since(
                start_date.clone(),
                end_date.clone(),
                period.clone(),
                account_ids.clone(),
                excluded_account_ids.clone(),
                None,
                exclusions,
            )
            .await;

        if let Ok(ref chart_line) = result {
            if let Ok(json) = serde_json::to_string(chart_line) {
                self.cache.set_earned_spent(
                    start_date,
                    end_date,
                    period,
                    account_ids,
                    excluded_account_ids,
                    exclusions,
                    json,
                );
            }
        }

        result
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn get_earned_spent_with_since(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        excluded_account_ids: Option<Vec<String>>,
        since: Option<String>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        use crate::models::chart::ChartDataSet;

        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = since.clone().or(start_date).unwrap_or_else(|| {
            (Utc::now() - Duration::days(30))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.unwrap_or_else(|| "1D".to_string());

        let all_transactions = self
            .fetch_all_transactions(
                &start,
                &end,
                account_ids.as_ref(),
                None,
                excluded_account_ids.as_deref(),
            )
            .await?;

        // Build a set of selected account IDs for transfer filtering
        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        // Flatten all transactions into individual journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        // Classify each journal individually.
        // A journal counts as earned if it's a deposit INTO a selected account
        // from outside (source not selected). A journal counts as spent if it's
        // a withdrawal FROM a selected account to outside (dest not selected).
        // Transfers between selected accounts are excluded entirely.
        let mut earned_entries: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        let mut spent_entries: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        // Seed all period keys with 0.0
        let period_keys = Self::generate_period_keys(&start, &end, &period_val).unwrap_or_default();
        let last_period_key = period_keys.last().cloned();
        for key in &period_keys {
            earned_entries.insert(key.clone(), 0.0);
            spent_entries.insert(key.clone(), 0.0);
        }

        let get_period_key = |date_str: &str, period: &str| -> String {
            let key = Self::get_period_key(date_str, period, Some(&end));
            // Fallback: if the static method couldn't parse the date, try date-only parsing
            if key == date_str {
                if let Some(date_part) = date_str.split('T').next() {
                    if let Ok(date) = chrono::NaiveDate::parse_from_str(date_part, "%Y-%m-%d") {
                        let parsed_key = date.format("%Y-%m-%dT00:00:00+00:00").to_string();
                        // If the parsed key isn't in the generated period keys
                        // (partial end month), fall back to the last period key
                        return if period_keys.contains(&parsed_key) {
                            parsed_key
                        } else {
                            last_period_key.clone().unwrap_or(parsed_key)
                        };
                    }
                }
            }
            // If the key isn't in the generated period keys (partial end month),
            // fall back to the last period key so amounts flow into the prior
            // full month's chart point instead of creating a dangling point.
            if period_keys.contains(&key) {
                key
            } else {
                last_period_key.clone().unwrap_or(key)
            }
        };

        for journal in &all_journals {
            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                continue;
            }

            // Classify based on type and direction of flow (shared helper
            // so categories/top-expenses agree with these totals).
            let is_earned = journal_counts_earned(journal, &selected_ids);
            let is_spent = journal_counts_spent(journal, &selected_ids);

            if is_earned || is_spent {
                if let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) {
                    if let Ok(amount) = amount_str.parse::<f64>() {
                        if let Some(date) = journal.get("date").and_then(|d| d.as_str()) {
                            let key = get_period_key(date, &period_val);
                            if is_earned {
                                *earned_entries.entry(key.clone()).or_insert(0.0) += amount;
                            }
                            if is_spent {
                                *spent_entries.entry(key).or_insert(0.0) += amount;
                            }
                            if currency_symbol.is_none() {
                                currency_symbol = journal
                                    .get("currency_symbol")
                                    .and_then(|s| s.as_str())
                                    .map(String::from);
                                currency_code = journal
                                    .get("currency_code")
                                    .and_then(|s| s.as_str())
                                    .map(String::from);
                            }
                        }
                    }
                }
            }
        }

        Ok(vec![
            ChartDataSet {
                label: "earned".to_string(),
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(earned_entries).unwrap(),
            },
            ChartDataSet {
                label: "spent".to_string(),
                currency_symbol,
                currency_code,
                entries: serde_json::to_value(spent_entries).unwrap(),
            },
        ])
    }

    /// Sum earned and spent over a date range using the same journal-level
    /// classification as `get_earned_spent`. Returns
    /// (earned, spent, currency_symbol, currency_code).
    async fn sum_earned_spent_for_range(
        &self,
        start: &str,
        end: &str,
        account_ids: Option<&Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<(f64, f64, Option<String>, Option<String>), String> {
        let all_transactions = self
            .fetch_all_transactions(start, end, account_ids, None, None)
            .await?;

        let selected_ids: std::collections::HashSet<String> = account_ids
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        // Flatten transactions into individual journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        let mut earned = 0.0f64;
        let mut spent = 0.0f64;
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for journal in &all_journals {
            if journal_is_excluded(exclusions, journal) {
                continue;
            }
            let is_earned = journal_counts_earned(journal, &selected_ids);
            let is_spent = journal_counts_spent(journal, &selected_ids);
            if is_earned || is_spent {
                if let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) {
                    if let Ok(amount) = amount_str.parse::<f64>() {
                        if is_earned {
                            earned += amount;
                        }
                        if is_spent {
                            spent += amount;
                        }
                    }
                }
            }
            if currency_symbol.is_none() {
                currency_symbol = journal
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                currency_code = journal
                    .get("currency_code")
                    .and_then(|s| s.as_str())
                    .map(String::from);
            }
        }

        Ok((earned, spent, currency_symbol, currency_code))
    }

    /// Compute the date ranges for the "Saved this Month" tile: the current
    /// (partial) month from the first of the month to `now`, and the
    /// previous (full) month. Returns
    /// (cur_start, cur_end, prev_start, prev_end).
    ///
    /// Kept as a pure function so the month-boundary math (including the
    /// January -> December-of-previous-year rollover) is unit-testable.
    pub fn saved_this_month_ranges(now: NaiveDate) -> (NaiveDate, NaiveDate, NaiveDate, NaiveDate) {
        let cur_start =
            NaiveDate::from_ymd_opt(now.year(), now.month(), 1).expect("valid current month start");
        let cur_end = now;
        let prev_end = cur_start - Duration::days(1);
        let prev_start = NaiveDate::from_ymd_opt(prev_end.year(), prev_end.month(), 1)
            .expect("valid previous month start");
        (cur_start, cur_end, prev_start, prev_end)
    }

    /// Compute the "Saved this Month" tile: current calendar month (start of
    /// month to today) compared against the previous full month.
    pub async fn get_saved_this_month(
        &self,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<SavedThisMonth, String> {
        let now = Utc::now().date_naive();
        let (cur_start, cur_end, prev_start, prev_end) = Self::saved_this_month_ranges(now);
        let month_key = format!("{}-{:02}", cur_start.year(), cur_start.month());

        // Check cache first
        if let Some(cached) =
            self.cache
                .get_saved_this_month(&month_key, account_ids.as_ref(), exclusions)
        {
            debug!("Cache hit for saved this month");
            return serde_json::from_str(&cached)
                .map_err(|e| format!("Failed to deserialize cached saved this month: {}", e));
        }

        let (cur_earned, cur_spent, mut symbol, mut code) = self
            .sum_earned_spent_for_range(
                &cur_start.format("%Y-%m-%d").to_string(),
                &cur_end.format("%Y-%m-%d").to_string(),
                account_ids.as_ref(),
                exclusions,
            )
            .await?;

        let (prev_earned, prev_spent, prev_symbol, prev_code) = self
            .sum_earned_spent_for_range(
                &prev_start.format("%Y-%m-%d").to_string(),
                &prev_end.format("%Y-%m-%d").to_string(),
                account_ids.as_ref(),
                exclusions,
            )
            .await?;

        if symbol.is_none() {
            symbol = prev_symbol;
        }
        if code.is_none() {
            code = prev_code;
        }

        let cur_saved = cur_earned - cur_spent;
        let prev_saved = prev_earned - prev_spent;

        let result = SavedThisMonth {
            currency_symbol: symbol,
            currency_code: code,
            current_month: MonthStats {
                label: cur_start.format("%B %Y").to_string(),
                earned: cur_earned,
                spent: cur_spent,
                saved: cur_saved,
            },
            previous_month: MonthStats {
                label: prev_start.format("%B %Y").to_string(),
                earned: prev_earned,
                spent: prev_spent,
                saved: prev_saved,
            },
            difference: cur_saved - prev_saved,
            current_month_start: cur_start.format("%Y-%m-%d").to_string(),
            current_month_end: cur_end.format("%Y-%m-%d").to_string(),
        };

        if let Ok(json) = serde_json::to_string(&result) {
            self.cache
                .set_saved_this_month(&month_key, account_ids.as_ref(), exclusions, json);
        }

        Ok(result)
    }

    /// Compute the reimbursement summary for [start, end]: work expenses
    /// (spent journals matching `expense_categories` / `expense_budgets`
    /// markers) vs reimbursements (earned journals matching
    /// `reimbursement_categories` markers), bucketed per calendar month.
    ///
    /// Amounts are positive magnitudes (journal amounts are signed in the
    /// Firefly API; the withdrawal side is negative). All figures come from
    /// the same transaction set, so the month buckets and the breakdowns
    /// always sum to the headline totals.
    pub async fn get_reimbursement_summary(
        &self,
        start: &str,
        end: &str,
        expense_categories: &[String],
        expense_budgets: &[String],
        reimbursement_categories: &[String],
    ) -> Result<crate::models::ReimbursementSummary, String> {
        use crate::models::reimbursement::{
            is_reimbursement, is_work_expense, month_bucket_labels, pct_reimbursed,
            ReimbursementBreakdownItem, ReimbursementMonth, ReimbursementSummary,
        };
        use crate::models::Exclusions;

        let start_date = NaiveDate::parse_from_str(start, "%Y-%m-%d")
            .map_err(|e| format!("Invalid start date: {}", e))?;
        let end_date = NaiveDate::parse_from_str(end, "%Y-%m-%d")
            .map_err(|e| format!("Invalid end date: {}", e))?;
        if end_date < start_date {
            return Err("Invalid date range: end is before start".to_string());
        }

        let expense_markers =
            Exclusions::new(expense_categories.to_vec(), expense_budgets.to_vec());
        let reimbursement_markers = Exclusions::new(reimbursement_categories.to_vec(), Vec::new());

        // Check cache first
        if let Some(cached) = self.cache.get_reimbursement_summary(
            start,
            end,
            &expense_markers,
            &reimbursement_markers,
        ) {
            debug!("Cache hit for reimbursement summary");
            return serde_json::from_str(&cached)
                .map_err(|e| format!("Failed to deserialize cached reimbursement summary: {}", e));
        }

        let all_transactions = self
            .fetch_all_transactions(start, end, None, None, None)
            .await
            .map_err(|e| format!("Failed to load transactions: {}", e))?;

        let labels = month_bucket_labels(start_date, end_date);
        let mut spent_by_month: std::collections::HashMap<String, f64> =
            labels.iter().map(|l| (l.clone(), 0.0)).collect();
        let mut reimbursed_by_month: std::collections::HashMap<String, f64> =
            labels.iter().map(|l| (l.clone(), 0.0)).collect();

        let mut expense_totals: std::collections::HashMap<(String, Option<String>), f64> =
            std::collections::HashMap::new();
        let mut reimbursement_totals: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();

        let mut spent_total = 0.0f64;
        let mut reimbursed_total = 0.0f64;
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for tx in &all_transactions {
            if let Some(arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in arr {
                    let (is_expense, is_reimb) = (
                        is_work_expense(journal, &expense_markers),
                        is_reimbursement(journal, &reimbursement_markers),
                    );
                    if !is_expense && !is_reimb {
                        if currency_symbol.is_none() {
                            currency_symbol = journal
                                .get("currency_symbol")
                                .and_then(|s| s.as_str())
                                .map(String::from);
                            currency_code = journal
                                .get("currency_code")
                                .and_then(|c| c.as_str())
                                .map(String::from);
                        }
                        continue;
                    }

                    let amount = journal
                        .get("amount")
                        .and_then(|a| a.as_str())
                        .and_then(|a| a.parse::<f64>().ok())
                        .map(|a| a.abs())
                        .unwrap_or(0.0);

                    // "YYYY-MM" bucket from the journal date (ISO-8601).
                    let bucket = journal
                        .get("date")
                        .and_then(|d| d.as_str())
                        .and_then(|d| d.split('T').next())
                        .and_then(|d| d.get(..7));

                    let (category, budget) = journal_exclusion_names(journal);
                    let category = category.filter(|c| !c.is_empty());
                    let budget = budget.filter(|b| !b.is_empty());

                    if is_expense {
                        spent_total += amount;
                        *expense_totals
                            .entry((
                                category.unwrap_or("Uncategorized").to_string(),
                                budget.map(|b| b.to_string()),
                            ))
                            .or_insert(0.0) += amount;
                        if let Some(b) = bucket {
                            if let Some(v) = spent_by_month.get_mut(b) {
                                *v += amount;
                            }
                        }
                    }
                    if is_reimb {
                        reimbursed_total += amount;
                        *reimbursement_totals
                            .entry(category.unwrap_or("Uncategorized").to_string())
                            .or_insert(0.0) += amount;
                        if let Some(b) = bucket {
                            if let Some(v) = reimbursed_by_month.get_mut(b) {
                                *v += amount;
                            }
                        }
                    }

                    if currency_symbol.is_none() {
                        currency_symbol = journal
                            .get("currency_symbol")
                            .and_then(|s| s.as_str())
                            .map(String::from);
                        currency_code = journal
                            .get("currency_code")
                            .and_then(|c| c.as_str())
                            .map(String::from);
                    }
                }
            }
        }

        let months = labels
            .into_iter()
            .map(|label| {
                let m_spent = spent_by_month.get(&label).copied().unwrap_or(0.0);
                let m_reimbursed = reimbursed_by_month.get(&label).copied().unwrap_or(0.0);
                ReimbursementMonth {
                    net: m_reimbursed - m_spent,
                    label,
                    spent: m_spent,
                    reimbursed: m_reimbursed,
                }
            })
            .collect();

        let mut expense_breakdown: Vec<ReimbursementBreakdownItem> = expense_totals
            .into_iter()
            .map(|((category, budget), amount)| ReimbursementBreakdownItem {
                category,
                budget,
                amount,
            })
            .collect();
        expense_breakdown.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.category.cmp(&b.category))
        });

        let mut reimbursement_breakdown: Vec<ReimbursementBreakdownItem> = reimbursement_totals
            .into_iter()
            .map(|(category, amount)| ReimbursementBreakdownItem {
                category,
                budget: None,
                amount,
            })
            .collect();
        reimbursement_breakdown.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.category.cmp(&b.category))
        });

        let result = ReimbursementSummary {
            start: start.to_string(),
            end: end.to_string(),
            spent: spent_total,
            reimbursed: reimbursed_total,
            net: reimbursed_total - spent_total,
            pct_reimbursed: pct_reimbursed(reimbursed_total, spent_total),
            months,
            expense_breakdown,
            reimbursement_breakdown,
            currency_code,
            currency_symbol,
        };

        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_reimbursement_summary(
                start,
                end,
                &expense_markers,
                &reimbursement_markers,
                json,
            );
        }

        Ok(result)
    }

    /// Sum all numeric values in a ChartDataSet entries object
    fn sum_entries(entries: &serde_json::Value) -> f64 {
        if let serde_json::Value::Object(map) = entries {
            map.values().filter_map(|v| v.as_f64()).sum()
        } else {
            0.0
        }
    }

    pub async fn get_expenses_by_category(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        graph_mode: Option<String>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        let is_parent_mode = graph_mode.as_deref() == Some("parent");
        // Check cache first
        if let Some(cached_json) = self.cache.get_expenses_by_category(
            start_date.clone(),
            end_date.clone(),
            period.clone(),
            account_ids.clone(),
            graph_mode.clone(),
            exclusions,
        ) {
            debug!("Cache hit for expenses by category");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached expenses: {}", e));
        }

        use crate::models::chart::ChartDataSet;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1M".to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        // Flatten transactions into journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        // Build selected account set for transfer filtering
        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        // Filter to "spent" journals (withdrawals + outbound transfers), group by category + period
        let mut category_entries: std::collections::HashMap<
            String,
            std::collections::HashMap<String, f64>,
        > = std::collections::HashMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for journal in &all_journals {
            if !is_journal_spent(journal, &selected_ids) {
                continue;
            }

            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                continue;
            }

            let full_category = journal
                .get("category_name")
                .and_then(|c| c.as_str())
                .map(String::from)
                .unwrap_or_else(|| "Uncategorized".to_string());

            // In parent mode, extract just the part before ":" as the label
            let category_name = if is_parent_mode {
                full_category
                    .split(':')
                    .next()
                    .unwrap_or(&full_category)
                    .trim()
                    .to_string()
            } else {
                full_category
            };

            if let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) {
                if let Ok(amount) = amount_str.parse::<f64>() {
                    if let Some(date) = journal.get("date").and_then(|d| d.as_str()) {
                        let period_key = Self::get_period_key(date, &period_val, Some(&end));

                        let entries = category_entries.entry(category_name).or_default();
                        *entries.entry(period_key).or_insert(0.0) += amount;
                    }
                }
            }

            if currency_symbol.is_none() {
                currency_symbol = journal
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                currency_code = journal
                    .get("currency_code")
                    .and_then(|s| s.as_str())
                    .map(String::from);
            }
        }

        // Convert to ChartLine: one ChartDataSet per category
        let mut chart: Vec<ChartDataSet> = category_entries
            .into_iter()
            .map(|(label, entries)| ChartDataSet {
                label,
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(entries).unwrap(),
            })
            .collect();

        // Sort by total spend descending
        chart.sort_by(|a, b| {
            let sum_a = Self::sum_entries(&a.entries);
            let sum_b = Self::sum_entries(&b.entries);
            sum_b
                .partial_cmp(&sum_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Cache the result
        if let Ok(json) = serde_json::to_string(&chart) {
            self.cache.set_expenses_by_category(
                start_date,
                end_date,
                period,
                account_ids,
                graph_mode,
                exclusions,
                json,
            );
        }

        Ok(chart)
    }

    pub async fn get_net_worth(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
    ) -> Result<ChartLine, String> {
        // Check cache first
        if let Some(cached_json) =
            self.cache
                .get_net_worth(start_date.clone(), end_date.clone(), period.clone())
        {
            debug!("Cache hit for net worth");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached net worth: {}", e));
        }

        use crate::models::chart::ChartDataSet;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1M".to_string());

        let url = format!("{}/v1/chart/account/overview", self.base_url());

        let asset_query = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
            ("period".to_string(), period_val.clone()),
            ("preselected".to_string(), "assets".to_string()),
        ];
        let asset_response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&asset_query)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let asset_data: ChartLine = asset_response.json().await.map_err(|e| e.to_string())?;

        let liability_query = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
            ("period".to_string(), period_val.clone()),
            ("preselected".to_string(), "liabilities".to_string()),
        ];
        let liability_response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&liability_query)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let liability_data: ChartLine =
            liability_response.json().await.map_err(|e| e.to_string())?;

        let mut net_worth_entries: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for dataset in &asset_data {
            for (date, amount) in parse_chart_entries(&dataset.entries) {
                let date_part = date.split('T').next().unwrap_or(&date).to_string();
                *net_worth_entries.entry(date_part).or_insert(0.0) += amount;
                if currency_symbol.is_none() {
                    currency_symbol = dataset.currency_symbol.clone();
                    currency_code = dataset.currency_code.clone();
                }
            }
        }

        // Firefly III reports liability (debt) account balances as
        // NEGATIVE values (a $2,000 credit card debt has balance -2000),
        // so net worth is the plain sum of the asset and liability
        // balances — the same summation Firefly III itself uses for its
        // net worth (assets plus negative debt). "Owed to you" liability
        // accounts have positive balances and are added as assets are.
        for dataset in &liability_data {
            for (date, amount) in parse_chart_entries(&dataset.entries) {
                let date_part = date.split('T').next().unwrap_or(&date).to_string();
                *net_worth_entries.entry(date_part).or_insert(0.0) += amount;
            }
        }

        let mut entries_vec: Vec<serde_json::Value> = net_worth_entries
            .into_iter()
            .map(|(date, ba)| serde_json::json!({"date": date, "ba": ba}))
            .collect();
        entries_vec.sort_by(|a, b| {
            a["date"]
                .as_str()
                .unwrap_or("")
                .cmp(b["date"].as_str().unwrap_or(""))
        });

        let result = vec![ChartDataSet {
            label: "Net Worth".to_string(),
            currency_symbol,
            currency_code,
            entries: serde_json::Value::Array(entries_vec),
        }];

        // Cache the result
        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_net_worth(start_date, end_date, period, json);
        }

        Ok(result)
    }

    pub async fn get_budgets(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Result<Vec<crate::models::BudgetRead>, String> {
        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            (Utc::now() - Duration::days(30))
                .format("%Y-%m-%d")
                .to_string()
        });

        // Check cache
        if let Some(cached) = self
            .cache
            .get_budgets(Some(start.clone()), Some(end.clone()))
        {
            debug!("Cache hit for budgets: {} to {}", start, end);
            let response: BudgetListResponse =
                serde_json::from_str(&cached).map_err(|e| e.to_string())?;
            return Ok(response.budgets());
        }
        debug!("Cache miss for budgets: {} to {}", start, end);

        let url = format!("{}/v1/budgets", self.base_url());
        let query = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
        ];

        let response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&query)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let body = response.text().await.map_err(|e| e.to_string())?;

        // Cache the raw JSON
        self.cache.set_budgets(Some(start), Some(end), body.clone());

        let budget_response: BudgetListResponse =
            serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(budget_response.budgets())
    }

    pub async fn get_budget_spent(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            (Utc::now() - Duration::days(30))
                .format("%Y-%m-%d")
                .to_string()
        });

        // Check cache
        if let Some(cached) =
            self.cache
                .get_budget_spent(Some(start.clone()), Some(end.clone()), exclusions)
        {
            debug!("Cache hit for budget_spent: {} to {}", start, end);
            let chart: ChartLine = serde_json::from_str(&cached).map_err(|e| e.to_string())?;
            return Ok(chart);
        }
        debug!("Cache miss for budget_spent: {} to {}", start, end);

        let url = format!("{}/v1/chart/budget/overview", self.base_url());
        let query = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
        ];

        let response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&query)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let body = response.text().await.map_err(|e| e.to_string())?;

        // Cache the raw JSON
        self.cache
            .set_budget_spent(Some(start), Some(end), exclusions, body.clone());

        let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let chart = match &value {
            serde_json::Value::Array(_arr) => {
                // Direct array format
                serde_json::from_value(value).map_err(|e| e.to_string())?
            }
            serde_json::Value::Object(map) => {
                // Object format: collect all arrays into a single ChartLine
                let mut all_datasets = Vec::new();
                for (_key, val) in map {
                    if let serde_json::Value::Array(arr) = val {
                        for item in arr {
                            if let Ok(ds) = serde_json::from_value::<ChartDataSet>(item.clone()) {
                                all_datasets.push(ds);
                            }
                        }
                    }
                }
                all_datasets
            }
            _ => return Err("Unexpected budget chart response format".to_string()),
        };
        debug!("budget_spent: {} datasets parsed", chart.len());

        // Drop datasets for excluded budgets (Firefly aggregates this endpoint
        // server-side, so category exclusions cannot be applied here)
        let mut chart = chart;
        if !exclusions.budgets.is_empty() {
            chart.retain(|ds| !exclusions.is_budget_excluded(&ds.label));
        }
        Ok(chart)
    }

    fn get_period_key(date_str: &str, period: &str, end_date: Option<&str>) -> String {
        let end_parsed =
            end_date.and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());

        if let Some(date) = parse_tx_date(date_str) {
            let key = match period {
                "1M" => {
                    let first_of_next = chrono::NaiveDate::from_ymd_opt(
                        if date.month() == 12 {
                            date.year() + 1
                        } else {
                            date.year()
                        },
                        if date.month() == 12 {
                            1
                        } else {
                            date.month() + 1
                        },
                        1,
                    )
                    .unwrap();
                    let last_of_month = first_of_next - chrono::Duration::days(1);
                    let key_date = if let Some(ref end_dt) = end_parsed {
                        if last_of_month > *end_dt {
                            *end_dt
                        } else {
                            last_of_month
                        }
                    } else {
                        last_of_month
                    };
                    key_date.format("%Y-%m-%dT00:00:00+00:00").to_string()
                }
                "1Q" => {
                    let quarter_month = match date.month() {
                        1..=3 => 1,
                        4..=6 => 4,
                        7..=9 => 7,
                        10..=12 => 10,
                        _ => 1,
                    };
                    chrono::NaiveDate::from_ymd_opt(date.year(), quarter_month, 1)
                        .unwrap()
                        .format("%Y-%m-%dT00:00:00+00:00")
                        .to_string()
                }
                "1W" => {
                    let monday =
                        date - chrono::Duration::days(date.weekday().num_days_from_monday() as i64);
                    monday.format("%Y-%m-%dT00:00:00+00:00").to_string()
                }
                "1Y" => chrono::NaiveDate::from_ymd_opt(date.year(), 1, 1)
                    .unwrap()
                    .format("%Y-%m-%dT00:00:00+00:00")
                    .to_string(),
                _ => date.format("%Y-%m-%dT00:00:00+00:00").to_string(),
            };
            return key;
        }
        date_str.to_string()
    }

    pub async fn get_budget_spent_history(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        // Check cache first
        if let Some(cached_json) = self.cache.get_budget_spent_history(
            start_date.clone(),
            end_date.clone(),
            period.clone(),
            account_ids.clone(),
            exclusions,
        ) {
            debug!("Cache hit for budget spent history");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached budget spent hist: {}", e));
        }

        use crate::models::chart::ChartDataSet;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(30))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1D".to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        // Flatten transactions into journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        // Filter to journal entries with budget_name, group by date+budget
        let mut budget_entries: std::collections::HashMap<
            String,
            std::collections::HashMap<String, f64>,
        > = std::collections::HashMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        // Build selected account set for transfer filtering
        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        for journal in &all_journals {
            let journal_type = journal.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let source_id = journal
                .get("source_id")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            let dest_id = journal
                .get("destination_id")
                .and_then(|d| d.as_str())
                .unwrap_or("");

            // Only count "spent" transactions (withdrawals and outbound transfers to outside)
            let is_spent = match journal_type {
                "withdrawal" => true,
                "transfer" => {
                    // Transfer out of selected account to outside (dest not selected)
                    if selected_ids.is_empty() {
                        // No account filter: count all outbound transfers
                        !source_id.is_empty()
                    } else {
                        selected_ids.contains(source_id) && !selected_ids.contains(dest_id)
                    }
                }
                _ => false,
            };

            if !is_spent {
                continue;
            }

            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                continue;
            }

            // Only include journal entries that have a budget_name
            let budget_name = match journal.get("budget_name").and_then(|n| n.as_str()) {
                Some(name) if !name.is_empty() => name.to_string(),
                _ => continue,
            };

            if let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) {
                if let Ok(amount) = amount_str.parse::<f64>() {
                    if let Some(date) = journal.get("date").and_then(|d| d.as_str()) {
                        let period_key = Self::get_period_key(date, &period_val, Some(&end));

                        let entries = budget_entries.entry(budget_name).or_default();
                        *entries.entry(period_key).or_insert(0.0) += amount;
                    }
                }
            }

            if currency_symbol.is_none() {
                currency_symbol = journal
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                currency_code = journal
                    .get("currency_code")
                    .and_then(|s| s.as_str())
                    .map(String::from);
            }
        }

        // Convert to ChartLine: one ChartDataSet per budget
        let mut chart: Vec<ChartDataSet> = budget_entries
            .into_iter()
            .map(|(label, entries)| ChartDataSet {
                label,
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(entries).unwrap(),
            })
            .collect();

        // Sort by total spend descending
        chart.sort_by(|a, b| {
            let sum_a = Self::sum_entries(&a.entries);
            let sum_b = Self::sum_entries(&b.entries);
            sum_b
                .partial_cmp(&sum_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        debug!(
            "budget_spent_history: {} budgets, {} to {}",
            chart.len(),
            start,
            end
        );

        // Cache the result
        if let Ok(json) = serde_json::to_string(&chart) {
            self.cache.set_budget_spent_history(
                start_date,
                end_date,
                period,
                account_ids,
                exclusions,
                json,
            );
        }

        Ok(chart)
    }

    /// Time series of spend for the selected budgets, broken down per
    /// category or per destination account (the `budget_breakdown`
    /// widget type). Same transaction pipeline as every other spend
    /// chart (90-day chunking, spent journals only, account filter,
    /// exclusion filtering), then only journals charged to a selected
    /// budget are kept (an empty selection keeps all budgeted spend),
    /// grouped into one series per full `category_name` (`by="category"`,
    /// fallback "Uncategorized"), per main category — the part before
    /// ":" (`by="main_category"`) — or per `destination_name`
    /// (`by="destination"`, fallback "Unknown account"), bucketed by period key and sorted by total desc.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_budget_breakdown_chart(
        &self,
        budget_names: Vec<String>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        by: &str,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        let by_mode = match by {
            "destination" => "destination",
            "main_category" => "main_category",
            _ => "category",
        };
        if let Some(cached_json) = self.cache.get_budget_breakdown(
            &budget_names,
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            by_mode,
            account_ids.as_deref(),
            exclusions,
        ) {
            debug!("Cache hit for budget breakdown");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached budget breakdown: {}", e));
        }

        use crate::models::chart::ChartDataSet;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1M".to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        // Flatten transactions into journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();
        let budget_set: std::collections::HashSet<String> = budget_names.iter().cloned().collect();

        // Per series (category or destination account): period-key -> amount
        let mut series_entries: std::collections::HashMap<
            String,
            std::collections::HashMap<String, f64>,
        > = std::collections::HashMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for journal in &all_journals {
            if !is_journal_spent(journal, &selected_ids) {
                continue;
            }
            if journal_is_excluded(exclusions, journal) {
                continue;
            }
            // Only spend charged to one of the selected budgets is
            // broken down (an empty selection = all budgeted spend).
            let journal_budget = journal
                .get("budget_name")
                .and_then(|b| b.as_str())
                .unwrap_or("");
            if journal_budget.is_empty()
                || (!budget_set.is_empty() && !budget_set.contains(journal_budget))
            {
                continue;
            }
            let (Some(amount_str), Some(date)) = (
                journal.get("amount").and_then(|a| a.as_str()),
                journal.get("date").and_then(|d| d.as_str()),
            ) else {
                continue;
            };
            let Ok(amount) = amount_str.parse::<f64>() else {
                continue;
            };

            let series_name = if by_mode != "destination" {
                let category = journal
                    .get("category_name")
                    .and_then(|c| c.as_str())
                    .filter(|c| !c.trim().is_empty());
                match category {
                    // "Parent:Sub" collapses to "Parent" (same split as
                    // exclusions and the Sankey category flow).
                    Some(c) if by_mode == "main_category" => c
                        .split(':')
                        .next()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .unwrap_or(c)
                        .to_string(),
                    Some(c) => c.to_string(),
                    None => "Uncategorized".to_string(),
                }
            } else {
                journal
                    .get("destination_name")
                    .and_then(|d| d.as_str())
                    .filter(|d| !d.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| "Unknown account".to_string())
            };

            let period_key = Self::get_period_key(date, &period_val, Some(&end));
            let entries = series_entries.entry(series_name).or_default();
            *entries.entry(period_key).or_insert(0.0) += amount;

            if currency_symbol.is_none() {
                currency_symbol = journal
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                currency_code = journal
                    .get("currency_code")
                    .and_then(|c| c.as_str())
                    .map(String::from);
            }
        }

        // Convert to ChartLine: one ChartDataSet per series
        let mut chart: Vec<ChartDataSet> = series_entries
            .into_iter()
            .map(|(label, entries)| ChartDataSet {
                label,
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(entries).unwrap(),
            })
            .collect();

        // Sort by total spend descending. Spend is stored signed (negative
        // for withdrawals), so compare by absolute total: the costliest
        // series first.
        chart.sort_by(|a, b| {
            let sum_a = Self::sum_entries(&a.entries).abs();
            let sum_b = Self::sum_entries(&b.entries).abs();
            sum_b
                .partial_cmp(&sum_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        debug!(
            "budget_breakdown ({}): {} series, {} to {}",
            by_mode,
            chart.len(),
            start,
            end
        );

        // Cache the result
        if let Ok(json) = serde_json::to_string(&chart) {
            self.cache.set_budget_breakdown(
                &budget_names,
                start_date.as_deref(),
                end_date.as_deref(),
                period.as_deref(),
                by_mode,
                account_ids.as_deref(),
                exclusions,
                json,
            );
        }

        Ok(chart)
    }

    /// Fetch budget limit data from Firefly III for a specific budget and date range.
    /// Returns a list of BudgetPeriodLimit entries (one per period within the range).
    pub async fn get_budget_limit(
        &self,
        budget_id: &str,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Result<Vec<BudgetPeriodLimit>, String> {
        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            chrono::NaiveDate::from_ymd_opt(Utc::now().year(), 1, 1)
                .unwrap()
                .format("%Y-%m-%d")
                .to_string()
        });

        // Check cache
        if let Some(cached) =
            self.cache
                .get_budget_limit(budget_id, Some(start.clone()), Some(end.clone()))
        {
            debug!("Cache hit for budget limit: budget {}", budget_id);
            return serde_json::from_str(&cached)
                .map_err(|e| format!("Failed to deserialize cached budget limit: {}", e));
        }

        let url = format!("{}/v1/budget/limit", self.base_url());
        let query = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
            ("budget_id".to_string(), budget_id.to_string()),
        ];

        let response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&query)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_success() {
            return Err(format!(
                "API request for budget limit failed with status: {}",
                response.status()
            ));
        }

        let body = response.text().await.map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;

        // Firefly III returns either a single object or an array of objects
        let limits: Vec<BudgetPeriodLimit> = match &value {
            serde_json::Value::Array(arr) => arr
                .iter()
                .filter_map(BudgetPeriodLimit::from_value)
                .collect(),
            _ => {
                if let Some(limit) = BudgetPeriodLimit::from_value(&value) {
                    vec![limit]
                } else {
                    vec![]
                }
            }
        };

        // Cache the result
        if let Ok(json) = serde_json::to_string(&limits) {
            self.cache
                .set_budget_limit(budget_id, Some(start), Some(end), json);
        }

        debug!(
            "budget limit: {} periods for budget {}",
            limits.len(),
            budget_id
        );

        Ok(limits)
    }

    /// Fetch ALL budget limits that overlap [start, end] in a single call
    /// (GET /v1/budget-limits). Used by the monthly summary so one page load
    /// does not trigger one request per budget.
    pub async fn get_budget_limits(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Result<Vec<crate::models::BulkBudgetLimit>, String> {
        use crate::models::BulkBudgetLimit;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            (Utc::now() - Duration::days(30))
                .format("%Y-%m-%d")
                .to_string()
        });

        if let Some(cached) = self
            .cache
            .get_budget_limits(Some(start.clone()), Some(end.clone()))
        {
            debug!("Cache hit for bulk budget limits");
            return serde_json::from_str(&cached)
                .map_err(|e| format!("Failed to deserialize cached budget limits: {}", e));
        }

        let url = format!("{}/v1/budget-limits", self.base_url());
        let query = vec![
            ("start".to_string(), start.clone()),
            ("end".to_string(), end.clone()),
        ];

        let response = self
            .client
            .get(&url)
            .headers(self.get_headers()?)
            .query(&query)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        if !response.status().is_success() {
            return Err(format!(
                "API request for budget limits failed with status: {}",
                response.status()
            ));
        }

        let body = response.text().await.map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;

        // Firefly III returns a HAL+JSON envelope {data: [...]} (v6); older
        // versions return a bare array.
        let limits: Vec<BulkBudgetLimit> = match &value {
            serde_json::Value::Array(arr) => {
                arr.iter().filter_map(BulkBudgetLimit::from_value).collect()
            }
            _ => value
                .get("data")
                .and_then(|d| d.as_array())
                .map(|arr| arr.iter().filter_map(BulkBudgetLimit::from_value).collect())
                .unwrap_or_default(),
        };

        if let Ok(json) = serde_json::to_string(&limits) {
            self.cache
                .set_budget_limits(Some(start.clone()), Some(end.clone()), json);
        }

        debug!(
            "bulk budget limits: {} limits for {} to {}",
            limits.len(),
            start,
            end
        );
        Ok(limits)
    }

    /// Build a BudgetComparison for the given budget names.
    /// Fetches budget spent history for current and previous year,
    /// budget limits, and computes projections.
    pub async fn get_budget_comparison(
        &self,
        budget_names: Vec<String>,
        start_date: Option<String>,
        end_date: Option<String>,
        exclusions: &Exclusions,
    ) -> Result<Vec<BudgetComparison>, String> {
        let now = Utc::now();
        let current_year = now.year();
        let previous_year = current_year - 1;

        // Determine end date (default to end of current month)
        let end = end_date.unwrap_or_else(|| now.format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            chrono::NaiveDate::from_ymd_opt(current_year, 1, 1)
                .unwrap()
                .format("%Y-%m-%d")
                .to_string()
        });

        // Previous year date range
        let prev_start = chrono::NaiveDate::from_ymd_opt(previous_year, 1, 1)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();

        // Parse end date to determine which months should have data
        let end_naive =
            chrono::NaiveDate::parse_from_str(&end, "%Y-%m-%d").unwrap_or(now.date_naive());
        let current_month = end_naive.month();

        // Fetch budget list to get IDs
        let budgets = self
            .get_budgets(Some(prev_start.clone()), Some(end.clone()))
            .await?;

        // Fetch current year spent history
        let current_spent = self
            .get_budget_spent_history(
                Some(start.clone()),
                Some(end.clone()),
                Some("1M".to_string()),
                None,
                exclusions,
            )
            .await?;

        // Fetch previous year spent history
        let prev_end = chrono::NaiveDate::from_ymd_opt(previous_year, 12, 31)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();
        let prev_spent = self
            .get_budget_spent_history(
                Some(prev_start.clone()),
                Some(prev_end.clone()),
                Some("1M".to_string()),
                None,
                exclusions,
            )
            .await?;

        let months: Vec<String> = (1..=12)
            .map(|m| {
                chrono::NaiveDate::from_ymd_opt(current_year, m, 1)
                    .unwrap()
                    .format("%b")
                    .to_string()
            })
            .collect();

        // Build comparison for each budget
        let mut results: Vec<BudgetComparison> = Vec::new();

        for budget in &budgets {
            // Skip excluded budgets entirely
            if exclusions.is_budget_excluded(&budget.name) {
                continue;
            }

            // Skip if budget_names filter is specified and this budget is not in it
            if !budget_names.is_empty() && !budget_names.contains(&budget.name) {
                continue;
            }

            // Extract current year monthly spent
            let current_ds = current_spent.iter().find(|ds| ds.label == budget.name);
            let mut current_spent: Vec<Option<f64>> = vec![None; 12];
            if let Some(ds) = current_ds {
                if let Some(entries) = ds.entries.as_object() {
                    for (date_key, value) in entries {
                        if let Some(month_idx) = Self::month_index_from_date_key(date_key) {
                            let val = value
                                .as_f64()
                                .or_else(|| value.as_str().and_then(|s| s.parse::<f64>().ok()))
                                .map(|v| v.abs());
                            current_spent[month_idx as usize] = val;
                        }
                    }
                }
            }

            // Extract previous year monthly spent
            let prev_ds = prev_spent.iter().find(|ds| ds.label == budget.name);
            let mut prev_spent: Vec<Option<f64>> = vec![None; 12];
            if let Some(ds) = prev_ds {
                if let Some(entries) = ds.entries.as_object() {
                    for (date_key, value) in entries {
                        if let Some(month_idx) = Self::month_index_from_date_key(date_key) {
                            let val = value
                                .as_f64()
                                .or_else(|| value.as_str().and_then(|s| s.parse::<f64>().ok()))
                                .map(|v| v.abs());
                            prev_spent[month_idx as usize] = val;
                        }
                    }
                }
            }

            // Fetch and extract limits for this budget
            let mut current_limit: Vec<Option<f64>> = vec![None; 12];
            let mut prev_limit: Vec<Option<f64>> = vec![None; 12];

            if let Ok(limits) = self
                .get_budget_limit(&budget.id, Some(start.clone()), Some(end.clone()))
                .await
            {
                for limit in &limits {
                    if let (Some(month_idx), Some(year)) = (limit.month_index(), limit.year()) {
                        if year == current_year {
                            current_limit[month_idx as usize] = Some(limit.period_limit);
                        }
                    }
                }
            }

            if let Ok(limits) = self
                .get_budget_limit(&budget.id, Some(prev_start.clone()), Some(prev_end.clone()))
                .await
            {
                for limit in &limits {
                    if let (Some(month_idx), Some(year)) = (limit.month_index(), limit.year()) {
                        if year == previous_year {
                            prev_limit[month_idx as usize] = Some(limit.period_limit);
                        }
                    }
                }
            }

            // Build running totals
            let mut current_running: Vec<Option<f64>> = vec![None; 12];
            let mut running_sum: f64 = 0.0;
            let mut has_any = false;
            for i in 0..12 {
                if let Some(val) = current_spent[i] {
                    running_sum += val;
                    current_running[i] = Some(running_sum);
                    has_any = true;
                } else if has_any {
                    current_running[i] = Some(running_sum);
                }
            }

            let mut prev_running: Vec<Option<f64>> = vec![None; 12];
            running_sum = 0.0;
            has_any = false;
            for i in 0..12 {
                if let Some(val) = prev_spent[i] {
                    running_sum += val;
                    prev_running[i] = Some(running_sum);
                    has_any = true;
                } else if has_any {
                    prev_running[i] = Some(running_sum);
                }
            }

            // Zero out months beyond current month for current year
            for i in current_month as usize..12 {
                current_spent[i] = None;
                current_running[i] = None;
            }

            // Calculate projections
            let ytd_total: f64 = current_spent.iter().filter_map(|v| *v).sum();
            let prev_total: f64 = prev_spent.iter().filter_map(|v| *v).sum();
            let current_limit_total: Option<f64> = if current_limit.iter().any(|v| v.is_some()) {
                Some(current_limit.iter().filter_map(|v| *v).sum())
            } else {
                None
            };
            let prev_limit_total: Option<f64> = if prev_limit.iter().any(|v| v.is_some()) {
                Some(prev_limit.iter().filter_map(|v| *v).sum())
            } else {
                None
            };

            let months_elapsed = current_month as f64;
            let avg_monthly = if months_elapsed > 0.0 {
                ytd_total / months_elapsed
            } else {
                0.0
            };
            let projected_annual = avg_monthly * 12.0;

            let vs_last_year = if prev_total > 0.0 {
                let pct = ((projected_annual / prev_total) - 1.0) * 100.0;
                format!("{:+.1}%", pct)
            } else if projected_annual > 0.0 {
                "N/A (no previous data)".to_string()
            } else {
                "0.0%".to_string()
            };

            let vs_limit: Option<String> = current_limit_total.and_then(|limit| {
                if limit > 0.0 {
                    let pct = ((projected_annual / limit) - 1.0) * 100.0;
                    Some(format!("{:+.1}%", pct))
                } else {
                    None
                }
            });

            let on_track = current_limit_total
                .map(|limit| projected_annual <= limit)
                .unwrap_or(true);

            // Get currency from chart data
            let currency_symbol = current_ds
                .and_then(|ds| ds.currency_symbol.clone())
                .or_else(|| prev_ds.and_then(|ds| ds.currency_symbol.clone()));
            let currency_code = current_ds
                .and_then(|ds| ds.currency_code.clone())
                .or_else(|| prev_ds.and_then(|ds| ds.currency_code.clone()));

            results.push(BudgetComparison {
                budget_name: budget.name.clone(),
                current_year,
                previous_year,
                months: months.clone(),
                current_year_spent: current_spent,
                previous_year_spent: prev_spent,
                current_year_limit: current_limit,
                previous_year_limit: prev_limit,
                current_year_running: current_running,
                previous_year_running: prev_running,
                projections: BudgetComparisonProjections {
                    current_year_total: ytd_total,
                    current_year_projected: projected_annual,
                    previous_year_total: prev_total,
                    current_year_limit_total: current_limit_total,
                    previous_year_limit_total: prev_limit_total,
                    vs_last_year,
                    vs_limit,
                    on_track,
                },
                currency_symbol,
                currency_code,
            });
        }

        Ok(results)
    }

    /// Extract a month index (0-based, 0=January) from a date key string.
    /// Handles formats like "2026-01-01T00:00:00+00:00", "2026-01-01", etc.
    fn month_index_from_date_key(date_key: &str) -> Option<u32> {
        let date_str = date_key.split('T').next()?;
        let date = chrono::NaiveDate::parse_from_str(date_str, "%Y-%m-%d").ok()?;
        Some(date.month() - 1) // 0-indexed
    }
    fn get_headers(&self) -> Result<HeaderMap, String> {
        let mut headers = HeaderMap::new();
        let token = self.token();
        if !token.is_empty() {
            headers.insert(AUTHORIZATION, bearer_header(&token)?);
        }
        headers.insert(ACCEPT, HeaderValue::from_static("application/vnd.api+json"));
        Ok(headers)
    }

    fn chunk_date_range(start: &str, end: &str) -> Result<Vec<(String, String)>, String> {
        let start =
            chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d").map_err(|e| e.to_string())?;
        let end = chrono::NaiveDate::parse_from_str(end, "%Y-%m-%d").map_err(|e| e.to_string())?;

        let mut chunks = Vec::new();
        let mut current = start;

        while current <= end {
            let chunk_start = current;
            // Find the first day of the next month
            let mut next_month = current.with_day(1).unwrap();
            if next_month.month() == 12 {
                next_month = next_month
                    .with_year(next_month.year() + 1)
                    .unwrap()
                    .with_month(1)
                    .unwrap();
            } else {
                next_month = next_month.with_month(next_month.month() + 1).unwrap();
            }
            // Last day of current month = day before first day of next month
            let chunk_end = next_month.pred_opt().unwrap();

            // Clamp chunk_end to the overall end date
            let actual_end = if chunk_end > end { end } else { chunk_end };

            chunks.push((
                chunk_start.format("%Y-%m-%d").to_string(),
                actual_end.format("%Y-%m-%d").to_string(),
            ));

            // Move to the first day of the next month, or past end to stop
            current = if next_month > end {
                end + chrono::Duration::days(1)
            } else {
                next_month
            };
        }

        Ok(chunks)
    }

    /// Fetch every transaction page for one date chunk, caching the result
    /// in memory (keyed on start/end/type filter only, never on account
    /// filters — those are applied by `fetch_all_transactions` after the
    /// cache). Errors are never cached.
    ///
    /// Simultaneous callers for the same chunk share one download (R2):
    /// the first caller to miss the chunk cache runs the paging loop
    /// inside the chunk's `OnceCell`; every other caller awaits that same
    /// cell and receives its result. When the download ends, whether it
    /// worked or not, the chunk's in-flight marker is removed, so a later
    /// request starts fresh (a failed download is never cached). The
    /// marker is removed only while the map still holds this caller's own
    /// cell, and the result is stored only on the cache generation the
    /// download started on: a cache clear mid-download bumps the
    /// generation and drops the in-flight state, so the download cannot
    /// write stale data back into the cleared cache (issue #123).
    async fn fetch_chunk(
        &self,
        chunk_start: &str,
        chunk_end: &str,
        type_filter: Option<&str>,
    ) -> Result<Arc<Vec<serde_json::Value>>, String> {
        if let Some(cached) = self
            .cache
            .get_transaction_chunk(chunk_start, chunk_end, type_filter)
        {
            return Ok(cached);
        }

        // R2: concurrent callers for this chunk share one in-flight
        // download. The first caller to miss the chunk cache runs the
        // paging loop below inside `get_or_init`; the others await the
        // same `OnceCell` and receive its result. The cell stores the
        // whole `Result` — success or failure — so a caller that reaches
        // the cell while or after a failed download still gets that
        // failure instead of running the paging loop a second time. A
        // fresh download starts only from a fresh cell, and the entry is
        // removed as soon as the download ends. The generation returned
        // with the cell guards the cache write below (issue #123).
        let (in_flight, generation) =
            self.cache
                .in_flight_transaction_chunk(chunk_start, chunk_end, type_filter);

        let downloaded = in_flight
            .get_or_init(|| async {
                let url = format!("{}/v1/transactions", self.base_url());
                let mut page = 1usize;
                let page_size = 500usize;
                // Safety cap: 2000 pages x 500 = 1M transactions per monthly
                // chunk, far beyond any realistic user. Guards against a
                // misbehaving upstream that keeps returning full pages.
                const MAX_PAGES: usize = 2000;

                let mut items: Vec<serde_json::Value> = Vec::new();

                loop {
                    let mut params = vec![
                        ("start".to_string(), chunk_start.to_string()),
                        ("end".to_string(), chunk_end.to_string()),
                        // Firefly III paginates with `limit` + 1-based `page`;
                        // it has no `offset` parameter (sending one is ignored,
                        // which would re-fetch page 1 on every loop).
                        ("limit".to_string(), page_size.to_string()),
                        ("page".to_string(), page.to_string()),
                    ];
                    if let Some(t) = type_filter {
                        params.push(("type".to_string(), t.to_string()));
                    }

                    let response = self
                        .client
                        .get(&url)
                        .headers(self.get_headers()?)
                        .query(&params)
                        .send()
                        .await
                        .map_err(|e| e.to_string())?;
                    if !response.status().is_success() {
                        return Err(format!(
                            "Failed to fetch transactions: {}",
                            response.status()
                        ));
                    }

                    let json: serde_json::Value =
                        response.json().await.map_err(|e| e.to_string())?;
                    let data = json
                        .get("data")
                        .and_then(|d| d.as_array())
                        .cloned()
                        .unwrap_or_default();

                    if data.is_empty() {
                        break;
                    }
                    let data_len = data.len();
                    items.extend(data);
                    page += 1;
                    if data_len < page_size {
                        break;
                    }
                    if page > MAX_PAGES {
                        return Err(format!(
                            "Failed to fetch all transactions for {}..{}: still receiving full pages after {} requests",
                            chunk_start, chunk_end, MAX_PAGES
                        ));
                    }
                }

                Ok(Arc::new(items))
            })
            .await
            .clone();

        let items = match downloaded {
            Ok(items) => items,
            // Never cache a failure: drop the in-flight marker so the
            // next request downloads the chunk again. Only this caller's
            // own cell is removed, never a newer one (issue #123).
            Err(e) => {
                self.cache.remove_in_flight_transaction_chunk(
                    chunk_start,
                    chunk_end,
                    type_filter,
                    &in_flight,
                );
                return Err(e);
            }
        };

        // Store only while the cache is still on the generation this
        // download started on: a clear that landed mid-download bumps the
        // generation, and the stale result is dropped (issue #123). The
        // caller still receives the downloaded items either way.
        self.cache.set_transaction_chunk_if_generation(
            generation,
            chunk_start,
            chunk_end,
            type_filter,
            items.clone(),
        );
        // The download has ended; removing the in-flight marker is
        // idempotent, so every caller that observed the result may do it.
        self.cache.remove_in_flight_transaction_chunk(
            chunk_start,
            chunk_end,
            type_filter,
            &in_flight,
        );
        Ok(items.clone())
    }

    /// Maximum number of monthly chunks downloaded at once (R3.1). Fetching
    /// every month sequentially makes a full-year view wait on a dozen or
    /// more slow Firefly III requests in a row; four in flight hides most
    /// of that wait while keeping the load on a self-hosted Firefly III
    /// modest.
    const CHUNK_CONCURRENCY: usize = 4;

    async fn fetch_all_transactions(
        &self,
        start: &str,
        end: &str,
        account_ids: Option<&Vec<String>>,
        type_filter: Option<&str>,
        excluded_account_ids: Option<&[String]>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let chunks = Self::chunk_date_range(start, end)?;
        // Each chunk runs in its own task, so the client it borrows must be
        // 'static: clone it behind an Arc. reqwest::Client and Arc<DataCache>
        // share their inner state, so the clone is cheap.
        let client = Arc::new(Self {
            client: self.client.clone(),
            config: self.config.clone(),
            cache: self.cache.clone(),
        });
        // One permit per in-flight chunk: at most CHUNK_CONCURRENCY
        // downloads run at a time, no matter how many chunks there are.
        let semaphore = Arc::new(tokio::sync::Semaphore::new(Self::CHUNK_CONCURRENCY));
        let mut join_set = tokio::task::JoinSet::new();

        for (chunk_start, chunk_end) in chunks {
            // Acquire before spawning: with more chunks than permits the
            // driver waits here until a running chunk has finished.
            // acquire_owned: the permit must outlive this borrow, so it
            // owns its half of the semaphore instead of borrowing it.
            let permit = semaphore
                .clone()
                .acquire_owned()
                .await
                .map_err(|e| format!("Failed to fetch transactions: {}", e))?;
            let client = client.clone();
            let type_filter = type_filter.map(str::to_string);
            join_set.spawn(async move {
                let result = client
                    .fetch_chunk(&chunk_start, &chunk_end, type_filter.as_deref())
                    .await;
                // Drop the permit last so the next chunk starts as soon as
                // this one is done.
                drop(permit);
                result
            });
        }

        let mut all_transactions = std::collections::HashMap::new();
        while let Some(joined) = join_set.join_next().await {
            let items = match joined {
                Ok(items) => items,
                // The chunk task panicked instead of returning a result.
                Err(e) => return Err(format!("Failed to fetch transactions: {}", e)),
            };
            let items = match items {
                Ok(items) => items,
                // The first failed chunk wins; returning drops the
                // JoinSet, which aborts the chunks still in flight.
                Err(e) => return Err(e),
            };
            for tx in items.iter() {
                if let Some(id) = tx.get("id").and_then(|i| i.as_str()) {
                    all_transactions.insert(id.to_string(), tx.clone());
                }
            }
        }

        let mut all_transactions: Vec<serde_json::Value> = all_transactions.into_values().collect();

        if let Some(ids) = account_ids {
            if !ids.is_empty() {
                let id_set: std::collections::HashSet<String> = ids.iter().cloned().collect();
                all_transactions.retain(|tx| self.transaction_involves_account(tx, &id_set));
            }
        }
        if let Some(ids) = excluded_account_ids {
            if !ids.is_empty() {
                let excl_set: std::collections::HashSet<&str> =
                    ids.iter().map(String::as_str).collect();
                all_transactions.retain(|tx| !Self::transaction_touches_excluded(tx, &excl_set));
            }
        }
        Ok(all_transactions)
    }

    /// True when any journal in the transaction touches an excluded account
    /// (as source or destination). Such transactions are dropped entirely so
    /// excluding an account removes everything that flows through it.
    fn transaction_touches_excluded(
        tx: &serde_json::Value,
        excluded: &std::collections::HashSet<&str>,
    ) -> bool {
        tx.get("attributes")
            .and_then(|a| a.get("transactions"))
            .and_then(|t| t.as_array())
            .map(|transactions| {
                transactions.iter().any(|t| {
                    ["source_id", "destination_id"].iter().any(|f| {
                        t.get(*f)
                            .and_then(|v| v.as_str())
                            .map(|id| excluded.contains(id))
                            .unwrap_or(false)
                    })
                })
            })
            .unwrap_or(false)
    }

    fn transaction_involves_account(
        &self,
        tx: &serde_json::Value,
        account_ids: &std::collections::HashSet<String>,
    ) -> bool {
        tx.get("attributes")
            .and_then(|a| a.get("transactions"))
            .and_then(|t| t.as_array())
            .map(|transactions| {
                transactions.iter().any(|t| {
                    let source_match = t
                        .get("source_id")
                        .and_then(|s| s.as_str())
                        .map(|s| account_ids.contains(s))
                        .unwrap_or(false);
                    let dest_match = t
                        .get("destination_id")
                        .and_then(|d| d.as_str())
                        .map(|d| account_ids.contains(d))
                        .unwrap_or(false);
                    source_match || dest_match
                })
            })
            .unwrap_or(false)
    }

    fn generate_period_keys(
        start_date: &str,
        end_date: &str,
        period: &str,
    ) -> Result<Vec<String>, String> {
        let start =
            chrono::NaiveDate::parse_from_str(start_date, "%Y-%m-%d").map_err(|e| e.to_string())?;
        let end =
            chrono::NaiveDate::parse_from_str(end_date, "%Y-%m-%d").map_err(|e| e.to_string())?;
        let mut keys = Vec::new();
        let mut current = start;
        while current <= end {
            let key = match period {
                "1M" => {
                    let first_of_next = chrono::NaiveDate::from_ymd_opt(
                        if current.month() == 12 {
                            current.year() + 1
                        } else {
                            current.year()
                        },
                        if current.month() == 12 {
                            1
                        } else {
                            current.month() + 1
                        },
                        1,
                    )
                    .unwrap();
                    let last_of_month = first_of_next - chrono::Duration::days(1);
                    // If the month is partial (end date doesn't reach month end)
                    // and we already have a key for a previous month, skip this
                    // partial bucket to avoid showing two points one day apart
                    // (e.g., Aug 31 + Sep 1 when end date is Sep 1).
                    if last_of_month > end && !keys.is_empty() {
                        // Don't emit a key — advance past this partial month.
                        if current.month() == 12 {
                            current = current
                                .with_year(current.year() + 1)
                                .unwrap()
                                .with_month(1)
                                .unwrap();
                        } else {
                            current = current.with_month(current.month() + 1).unwrap();
                        }
                        continue;
                    }
                    // For the last (possibly partial) month, clamp key to end date.
                    let key_date = if last_of_month > end {
                        end
                    } else {
                        last_of_month
                    };
                    key_date.format("%Y-%m-%dT00:00:00+00:00").to_string()
                }
                "1Q" => {
                    let quarter_month = match current.month() {
                        1..=3 => 1,
                        4..=6 => 4,
                        7..=9 => 7,
                        10..=12 => 10,
                        _ => 1,
                    };
                    current
                        .with_month(quarter_month)
                        .unwrap()
                        .format("%Y-%m-%dT00:00:00+00:00")
                        .to_string()
                }
                "1W" => {
                    let monday = current
                        - chrono::Duration::days(current.weekday().num_days_from_monday() as i64);
                    monday.format("%Y-%m-%dT00:00:00+00:00").to_string()
                }
                _ => current.format("%Y-%m-%dT00:00:00+00:00").to_string(),
            };
            keys.push(key);
            match period {
                "1M" => {
                    if current.month() == 12 {
                        current = current
                            .with_year(current.year() + 1)
                            .unwrap()
                            .with_month(1)
                            .unwrap();
                    } else {
                        current = current.with_month(current.month() + 1).unwrap();
                    }
                }
                "1Q" => {
                    let current_quarter = ((current.month() - 1) / 3) + 1;
                    let next_quarter_start = current_quarter * 3 + 1;
                    if next_quarter_start > 12 {
                        current = current
                            .with_year(current.year() + 1)
                            .unwrap()
                            .with_month(1)
                            .unwrap();
                    } else {
                        current = current.with_month(next_quarter_start).unwrap();
                    }
                }
                "1W" => current += chrono::Duration::days(7),
                _ => current += chrono::Duration::days(1),
            }
        }
        Ok(keys)
    }

    /// Extract currency info from a list of transaction objects (from fetch_all_transactions).
    fn get_currency_from_transaction_list(
        txs: &[serde_json::Value],
    ) -> (Option<String>, Option<String>) {
        txs.iter()
            .filter_map(|t| t.get("attributes"))
            .filter_map(|attr| attr.get("transactions"))
            .filter_map(|trans_array| trans_array.as_array())
            .flatten()
            .find_map(|trans| {
                let symbol = trans
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                let code = trans
                    .get("currency_code")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                if symbol.is_some() || code.is_some() {
                    Some((symbol, code))
                } else {
                    None
                }
            })
            .unwrap_or((None, None))
    }

    /// Fetch all categories from Firefly III, cached.
    ///
    /// Firefly III paginates list endpoints with `limit` + 1-based `page`
    /// (default 50 per page), so a single un-paginated request only ever
    /// returned the first 50 categories. Loop over pages until one comes
    /// back short/empty so every category is fetched.
    ///
    /// Returns a list of ParentCategory objects (categories with subcategories derived from ":" splitting).
    pub async fn get_categories(&self) -> Result<Vec<ParentCategory>, String> {
        // Check cache first
        if let Some(cached_json) = self.cache.get_categories() {
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached categories: {}", e));
        }

        let url = format!("{}/v1/categories", self.base_url());
        const PAGE_SIZE: usize = 100;
        // Safety cap: 1000 pages x 100 = 100k categories, far beyond any
        // realistic user. Guards against a misbehaving upstream that keeps
        // returning full pages instead of ending with a short one.
        const MAX_PAGES: usize = 1000;

        let mut categories: Vec<CategoryRead> = Vec::new();
        let mut exhausted = false;
        for page in 1..=MAX_PAGES {
            let response = self
                .client
                .get(&url)
                .headers(self.get_headers()?)
                .query(&[
                    ("limit".to_string(), PAGE_SIZE.to_string()),
                    ("page".to_string(), page.to_string()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?;

            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                error!("API request failed with status: {}. Body: {}", status, body);
                return Err(format!("API request failed with status: {}", status));
            }

            let category_array: CategoryListResponse =
                response.json().await.map_err(|e| e.to_string())?;
            let batch = category_array.categories();
            if batch.len() < PAGE_SIZE {
                exhausted = true;
            }
            categories.extend(batch);
            if exhausted {
                break;
            }
        }
        if !exhausted {
            return Err(format!(
                "Failed to fetch all categories: still receiving full pages after {} requests",
                MAX_PAGES
            ));
        }

        // Group by parent category (split by ":")
        let mut parent_map: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
            std::collections::BTreeMap::new();
        for cat in &categories {
            let parts: Vec<&str> = cat.name.splitn(2, ':').collect();
            let parent = parts[0].trim().to_string();
            let subcat = if parts.len() > 1 {
                parts[1].trim().to_string()
            } else {
                "Other".to_string()
            };
            parent_map.entry(parent).or_default().insert(subcat);
        }

        let result: Vec<ParentCategory> = parent_map
            .into_iter()
            .map(|(name, subcats)| ParentCategory {
                name: name.clone(),
                category_type: name,
                subcategories: subcats.into_iter().collect(),
            })
            .collect();

        // Cache the result
        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_categories(json);
        }

        Ok(result)
    }

    /// Fetch all subscriptions ("bills" in the Firefly III v1 API) with
    /// pagination, sorted by name. Cached in the TTL cache.
    pub async fn get_subscriptions(&self) -> Result<Vec<Subscription>, String> {
        if let Some(cached_json) = self.cache.get_subscription_list() {
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached subscriptions: {}", e));
        }

        let url = format!("{}/v1/bills", self.base_url());
        const PAGE_SIZE: usize = 100;
        // Safety cap: 1000 pages x 100 = 100k subscriptions, far beyond any
        // realistic user.
        const MAX_PAGES: usize = 1000;

        let mut subs: Vec<Subscription> = Vec::new();
        let mut exhausted = false;
        for page in 1..=MAX_PAGES {
            let response = self
                .client
                .get(&url)
                .headers(self.get_headers()?)
                .query(&[
                    ("limit".to_string(), PAGE_SIZE.to_string()),
                    ("page".to_string(), page.to_string()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?;

            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                error!("API request failed with status: {}. Body: {}", status, body);
                return Err(format!(
                    "Failed to fetch subscriptions: API request failed with status {}",
                    status
                ));
            }

            let json: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
            let data = json
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            if data.len() < PAGE_SIZE {
                exhausted = true;
            }
            for item in &data {
                if let Some(sub) = Self::parse_subscription(item) {
                    subs.push(sub);
                }
            }
            if exhausted {
                break;
            }
        }
        if !exhausted {
            return Err(format!(
                "Failed to fetch all subscriptions: still receiving full pages after {} requests",
                MAX_PAGES
            ));
        }

        subs.sort_by_key(|a| a.name.to_lowercase());

        if let Ok(json) = serde_json::to_string(&subs) {
            self.cache.set_subscription_list(json);
        }

        Ok(subs)
    }

    /// Parse one Firefly III bill (`type: "bills"`) item into a
    /// `Subscription`. Items without an id are skipped.
    fn parse_subscription(item: &serde_json::Value) -> Option<Subscription> {
        let id = item
            .get("id")
            .and_then(|i| i.as_str())
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            return None;
        }
        let a = item.get("attributes");
        let str_field = |key: &str| -> Option<String> {
            a.and_then(|a| a.get(key))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        Some(Subscription {
            id,
            name: str_field("name").unwrap_or_else(|| "Unknown subscription".to_string()),
            currency_code: str_field("currency_code"),
            currency_symbol: str_field("currency_symbol"),
            amount_min: a
                .and_then(|a| a.get("amount_min"))
                .and_then(|v| v.as_str())
                .and_then(parse_amount),
            amount_max: a
                .and_then(|a| a.get("amount_max"))
                .and_then(|v| v.as_str())
                .and_then(parse_amount),
            amount_avg: a
                .and_then(|a| a.get("amount_avg"))
                .and_then(|v| v.as_str())
                .and_then(parse_amount),
            next_expected_match: str_field("next_expected_match"),
            active: a
                .and_then(|a| a.get("active"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
    }

    /// Fetch object groups that contain at least one subscription ("bill"),
    /// with each group's bill ids (for selection expansion) and names
    /// (display, first 20). Cached in the TTL cache.
    pub async fn get_subscription_groups(&self) -> Result<Vec<SubscriptionGroup>, String> {
        if let Some(cached_json) = self.cache.get_subscription_groups() {
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached subscription groups: {}", e));
        }

        let base = self.base_url();
        let url = format!("{base}/v1/object-groups");
        const PAGE_SIZE: usize = 100;
        const MAX_PAGES: usize = 1000;

        // 1. Every object group (id + title)
        let mut group_ids: Vec<(String, String)> = Vec::new();
        let mut exhausted = false;
        for page in 1..=MAX_PAGES {
            let response = self
                .client
                .get(&url)
                .headers(self.get_headers()?)
                .query(&[
                    ("limit".to_string(), PAGE_SIZE.to_string()),
                    ("page".to_string(), page.to_string()),
                ])
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                error!("API request failed with status: {}. Body: {}", status, body);
                return Err(format!(
                    "Failed to fetch subscription groups: API request failed with status {}",
                    status
                ));
            }
            let json: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
            let data = json
                .get("data")
                .and_then(|d| d.as_array())
                .cloned()
                .unwrap_or_default();
            if data.len() < PAGE_SIZE {
                exhausted = true;
            }
            for item in &data {
                let id = item
                    .get("id")
                    .and_then(|i| i.as_str())
                    .unwrap_or_default()
                    .to_string();
                if id.is_empty() {
                    continue;
                }
                let title = item
                    .get("attributes")
                    .and_then(|a| a.get("title"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("Unnamed group")
                    .to_string();
                group_ids.push((id, title));
            }
            if exhausted {
                break;
            }
        }
        if !exhausted {
            return Err(format!(
                "Failed to fetch all object groups: still receiving full pages after {} requests",
                MAX_PAGES
            ));
        }

        // 2. Bills per group (groups without bills are not subscription
        //    groups and are dropped)
        let mut result: Vec<SubscriptionGroup> = Vec::new();
        for (gid, title) in group_ids {
            let bills_url = format!("{base}/v1/object-groups/{gid}/bills");
            let mut bill_ids: Vec<String> = Vec::new();
            let mut bill_names: Vec<String> = Vec::new();
            let mut bills_exhausted = false;
            for page in 1..=MAX_PAGES {
                let response = self
                    .client
                    .get(&bills_url)
                    .headers(self.get_headers()?)
                    .query(&[
                        ("limit".to_string(), PAGE_SIZE.to_string()),
                        ("page".to_string(), page.to_string()),
                    ])
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !response.status().is_success() {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    error!(
                        "Failed to fetch bills for group {gid} with status: {}. Body: {}",
                        status, body
                    );
                    return Err(format!(
                        "Failed to fetch bills for subscription group {gid}: API status {status}"
                    ));
                }
                let json: serde_json::Value = response.json().await.map_err(|e| e.to_string())?;
                let data = json
                    .get("data")
                    .and_then(|d| d.as_array())
                    .cloned()
                    .unwrap_or_default();
                if data.len() < PAGE_SIZE {
                    bills_exhausted = true;
                }
                for item in &data {
                    let id = item
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let name = item
                        .get("attributes")
                        .and_then(|a| a.get("name"))
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !id.is_empty() {
                        bill_ids.push(id);
                    }
                    if !name.is_empty() {
                        bill_names.push(name);
                    }
                }
                if bills_exhausted {
                    break;
                }
            }
            if !bills_exhausted {
                return Err(format!(
                    "Failed to fetch all bills for subscription group {gid}: still receiving full pages"
                ));
            }
            if bill_ids.is_empty() {
                continue;
            }
            result.push(SubscriptionGroup {
                id: gid,
                name: title,
                bill_count: bill_ids.len(),
                bill_ids,
                bills: bill_names.into_iter().take(20).collect(),
            });
        }

        result.sort_by_key(|a| a.name.to_lowercase());

        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_subscription_groups(json);
        }

        Ok(result)
    }

    /// Cost over time for the selected subscriptions (bill ids), the bills
    /// of the selected object groups, or — when both selections are empty —
    /// every subscription. Journals are filtered to "spent" entries
    /// (withdrawals + outbound transfers) and bucketed per period, matching
    /// the other spend charts.
    ///
    /// `split_groups` (default off): when off, the bills of each selected
    /// object group are collapsed into a single series labelled with the
    /// group name (the group's total cost); when on, each bill gets its own
    /// series as before.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_subscription_spend_chart(
        &self,
        subscription_ids: Vec<String>,
        group_ids: Vec<String>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
        split_groups: bool,
    ) -> Result<ChartLine, String> {
        use crate::models::chart::ChartDataSet;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1M".to_string());

        // Stable (sorted, deduped) copies for the cache key
        let mut key_subs = subscription_ids.clone();
        key_subs.sort();
        key_subs.dedup();
        let mut key_groups = group_ids.clone();
        key_groups.sort();
        key_groups.dedup();

        if let Some(cached_json) = self.cache.get_subscription_spend(
            &key_subs,
            &key_groups,
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            exclusions,
            split_groups,
        ) {
            debug!("Cache hit for subscription spend");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached subscription spend: {}", e));
        }

        // Expand object groups into bill ids (+ names for the name-based
        // fallback match). The selected groups are kept for the
        // group-total aggregation below.
        let mut selected_ids: std::collections::HashSet<String> =
            subscription_ids.iter().cloned().collect();
        let mut selected_names: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let selected_groups: Vec<crate::models::SubscriptionGroup> = if group_ids.is_empty() {
            Vec::new()
        } else {
            self.get_subscription_groups()
                .await?
                .into_iter()
                .filter(|g| group_ids.contains(&g.id))
                .collect()
        };
        for g in &selected_groups {
            for bid in &g.bill_ids {
                selected_ids.insert(bid.clone());
            }
            for name in &g.bills {
                selected_names.insert(name.clone());
            }
        }
        let has_selection = !selected_ids.is_empty() || !selected_names.is_empty();

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        // Selected account set for the transfer filter (empty = no filter)
        let account_set: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        // key -> (label, period -> signed amount)
        let mut per_subscription: std::collections::BTreeMap<
            String,
            (String, std::collections::HashMap<String, f64>),
        > = std::collections::BTreeMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for tx in &all_transactions {
            let journals = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array());
            let Some(journals) = journals else { continue };
            for journal in journals {
                if !is_journal_spent(journal, &account_set) {
                    continue;
                }
                let sub_id = journal
                    .get("bill_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        journal
                            .get("subscription_id")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("");
                let sub_name = journal
                    .get("bill_name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        journal
                            .get("subscription_name")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("");
                if sub_id.is_empty() && sub_name.is_empty() {
                    continue;
                }
                if has_selection {
                    let id_match = !sub_id.is_empty() && selected_ids.contains(sub_id);
                    let name_match = !sub_name.is_empty() && selected_names.contains(sub_name);
                    if !id_match && !name_match {
                        continue;
                    }
                }
                if journal_is_excluded(exclusions, journal) {
                    continue;
                }
                let key = if !sub_id.is_empty() {
                    format!("id:{sub_id}")
                } else {
                    format!("name:{sub_name}")
                };
                let label = if !sub_name.is_empty() {
                    sub_name.to_string()
                } else {
                    format!("Subscription {sub_id}")
                };
                let Some(amount) = journal
                    .get("amount")
                    .and_then(|a| a.as_str())
                    .and_then(|a| a.parse::<f64>().ok())
                else {
                    continue;
                };
                let Some(date) = journal.get("date").and_then(|d| d.as_str()) else {
                    continue;
                };
                let period_key = Self::get_period_key(date, &period_val, Some(&end));

                let entry = per_subscription
                    .entry(key)
                    .or_insert_with(|| (label, std::collections::HashMap::new()));
                *entry.1.entry(period_key).or_insert(0.0) += amount;

                if currency_symbol.is_none() {
                    currency_symbol = journal
                        .get("currency_symbol")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                    currency_code = journal
                        .get("currency_code")
                        .and_then(|c| c.as_str())
                        .map(String::from);
                }
            }
        }

        // When groups are not split (default), collapse the bills of each
        // selected object group into one series labelled with the group
        // name — the group's entire cost per period. Bills not belonging
        // to a selected group (e.g. individually selected subscriptions)
        // keep their own series.
        let series = if !split_groups && !selected_groups.is_empty() {
            let mut group_of_key: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for g in &selected_groups {
                for bid in &g.bill_ids {
                    group_of_key.insert(format!("id:{bid}"), g.name.clone());
                }
                // Name-based membership is best-effort: the group listing
                // only carries the first 20 bill names.
                for name in &g.bills {
                    group_of_key.insert(format!("name:{name}"), g.name.clone());
                }
            }
            let mut merged: std::collections::BTreeMap<
                String,
                (String, std::collections::HashMap<String, f64>),
            > = std::collections::BTreeMap::new();
            for (key, (label, entries)) in per_subscription {
                match group_of_key.get(&key) {
                    Some(group_label) => {
                        let entry =
                            merged
                                .entry(format!("group:{group_label}"))
                                .or_insert_with(|| {
                                    (group_label.clone(), std::collections::HashMap::new())
                                });
                        for (period_key, amount) in entries {
                            *entry.1.entry(period_key).or_insert(0.0) += amount;
                        }
                    }
                    None => {
                        merged.insert(key, (label, entries));
                    }
                }
            }
            merged
        } else {
            per_subscription
        };

        let mut chart: Vec<ChartDataSet> = series
            .into_values()
            .map(|(label, entries)| ChartDataSet {
                label,
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(entries).unwrap(),
            })
            .collect();

        // Sort by total spend descending. Spend is stored signed (negative
        // for withdrawals), so compare by absolute total: the most
        // expensive subscription first.
        chart.sort_by(|a, b| {
            let sum_a = Self::sum_entries(&a.entries).abs();
            let sum_b = Self::sum_entries(&b.entries).abs();
            sum_b
                .partial_cmp(&sum_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        if let Ok(json) = serde_json::to_string(&chart) {
            self.cache.set_subscription_spend(
                &key_subs,
                &key_groups,
                start_date.as_deref(),
                end_date.as_deref(),
                period.as_deref(),
                account_ids.as_deref(),
                exclusions,
                split_groups,
                json,
            );
        }

        Ok(chart)
    }

    /// Get subcategory spend chart data for selected parent categories.
    /// When graph_mode is "parent", groups by parent category (one line per parent).
    /// Otherwise (default), groups by subcategory (one line per "parent > subcat").
    #[allow(clippy::too_many_arguments)]
    pub async fn get_subcategory_spend_chart(
        &self,
        parent_categories: Vec<String>,
        subcategories: Vec<String>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        graph_mode: Option<String>,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        let is_parent_mode = graph_mode.as_deref() == Some("parent");
        // Check cache first
        if let Some(cached_json) = self.cache.get_subcategory_spend(
            &parent_categories,
            &subcategories,
            start_date.clone(),
            end_date.clone(),
            period.clone(),
            account_ids.clone(),
            graph_mode.clone(),
            exclusions,
        ) {
            debug!("Cache hit for subcategory spend");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached subcat spend: {}", e));
        }

        use crate::models::chart::ChartDataSet;

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1M".to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        // Build a set of parent categories for filtering
        let parent_set: std::collections::HashSet<String> =
            parent_categories.iter().cloned().collect();

        // Build a set of specific subcategory filters (full "parent:subcat" names).
        // When non-empty, only these exact subcategories are included.
        let subcat_filter: std::collections::HashSet<String> =
            subcategories.iter().cloned().collect();

        // Flatten transactions into journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        // Build selected account set for transfer filtering
        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        // Filter to "spent" journals (withdrawals + outbound transfers), group by subcategory + period
        let mut subcat_entries: std::collections::HashMap<
            String,
            std::collections::HashMap<String, f64>,
        > = std::collections::HashMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for journal in &all_journals {
            if !is_journal_spent(journal, &selected_ids) {
                continue;
            }

            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                continue;
            }

            let full_category = journal
                .get("category_name")
                .and_then(|c| c.as_str())
                .unwrap_or("");

            // Skip if no category
            if full_category.is_empty() {
                continue;
            }

            // Split by ":" to get parent and subcategory
            let parts: Vec<&str> = full_category.splitn(2, ':').collect();
            let parent = parts[0].trim();
            let subcat = if parts.len() > 1 {
                parts[1].trim()
            } else {
                "Other"
            };

            // Skip if parent category not in selected list
            if !parent_set.contains(parent) {
                continue;
            }

            // If specific subcategories were requested, skip ones not in the filter
            if !subcat_filter.is_empty() {
                let full_name = format!("{}:{}", parent, subcat);
                if !subcat_filter.contains(&full_name) {
                    continue;
                }
            }

            if let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) {
                if let Ok(amount) = amount_str.parse::<f64>() {
                    if let Some(date) = journal.get("date").and_then(|d| d.as_str()) {
                        let period_key = Self::get_period_key(date, &period_val, Some(&end));

                        // In parent mode, group by parent only; otherwise by "parent > subcat"
                        let label = if is_parent_mode {
                            parent.to_string()
                        } else {
                            format!("{} > {}", parent, subcat)
                        };

                        let entries = subcat_entries.entry(label).or_default();
                        *entries.entry(period_key).or_insert(0.0) += amount;
                    }
                }
            }

            if currency_symbol.is_none() {
                currency_symbol = journal
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                currency_code = journal
                    .get("currency_code")
                    .and_then(|s| s.as_str())
                    .map(String::from);
            }
        }

        // Convert to ChartLine: one ChartDataSet per subcategory
        let mut chart: Vec<ChartDataSet> = subcat_entries
            .into_iter()
            .map(|(label, entries)| ChartDataSet {
                label,
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(entries).unwrap(),
            })
            .collect();

        // Sort by total spend descending
        chart.sort_by(|a, b| {
            let sum_a = Self::sum_entries(&a.entries);
            let sum_b = Self::sum_entries(&b.entries);
            sum_b
                .partial_cmp(&sum_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        // Cache the result
        if let Ok(json) = serde_json::to_string(&chart) {
            self.cache.set_subcategory_spend(
                &parent_categories,
                &subcategories,
                start_date,
                end_date,
                period,
                account_ids,
                graph_mode,
                exclusions,
                json,
            );
        }

        Ok(chart)
    }

    /// Time-series spending per user-defined label (see models/label.rs).
    /// One dataset per label (plus an optional "Unlabeled"), one point per
    /// period bucket. Uses the same transaction pipeline as the category
    /// spend charts.
    ///
    /// Spend not charged to a budget (empty `budget_name`) is always
    /// excluded: labels are a lens over budgets, so unbudgeted spend would
    /// skew the charts.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_label_spend_chart(
        &self,
        labels: Vec<Label>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        budget_names: Vec<String>,
        account_ids: Option<Vec<String>>,
        include_unlabeled: bool,
        exclusions: &Exclusions,
    ) -> Result<ChartLine, String> {
        use crate::models::label::classify;

        let labels_json = serde_json::to_string(&labels).unwrap_or_default();
        if let Some(cached_json) = self.cache.get_label_spend(
            &labels_json,
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            &budget_names,
            account_ids.as_deref(),
            exclusions,
            include_unlabeled,
        ) {
            debug!("Cache hit for label spend");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached label spend: {}", e));
        }

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });
        let period_val = period.clone().unwrap_or_else(|| "1M".to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();
        let budget_set: std::collections::HashSet<String> = budget_names.iter().cloned().collect();

        // Per period bucket: (full category name, amount) pairs
        let mut buckets: std::collections::BTreeMap<String, Vec<(Option<String>, f64)>> =
            std::collections::BTreeMap::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for journal in &all_journals {
            if !is_journal_spent(journal, &selected_ids) {
                continue;
            }
            if journal_is_excluded(exclusions, journal) {
                continue;
            }
            let journal_budget = journal
                .get("budget_name")
                .and_then(|b| b.as_str())
                .unwrap_or("");
            // Spend not charged to a budget is always excluded: labels are
            // a lens over budgets, so unbudgeted spend would skew the charts.
            if journal_budget.is_empty()
                || (!budget_set.is_empty() && !budget_set.contains(journal_budget))
            {
                continue;
            }
            let (Some(amount_str), Some(date)) = (
                journal.get("amount").and_then(|a| a.as_str()),
                journal.get("date").and_then(|d| d.as_str()),
            ) else {
                continue;
            };
            let Ok(amount) = amount_str.parse::<f64>() else {
                continue;
            };
            let full_category = journal
                .get("category_name")
                .and_then(|c| c.as_str())
                .filter(|c| !c.trim().is_empty())
                .map(str::to_string);
            let period_key = Self::get_period_key(date, &period_val, Some(&end));
            buckets
                .entry(period_key)
                .or_default()
                .push((full_category, amount));

            if currency_symbol.is_none() {
                currency_symbol = journal
                    .get("currency_symbol")
                    .and_then(|s| s.as_str())
                    .map(String::from);
                currency_code = journal
                    .get("currency_code")
                    .and_then(|c| c.as_str())
                    .map(String::from);
            }
        }

        // Classify each bucket against all labels at once.
        let mut per_label: std::collections::BTreeMap<
            String,
            std::collections::HashMap<String, f64>,
        > = std::collections::BTreeMap::new();
        let mut unlabeled: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        for (period_key, items) in &buckets {
            let classified = classify(items, &labels);
            for (name, amount) in &classified.by_label {
                per_label
                    .entry(name.clone())
                    .or_default()
                    .insert(period_key.clone(), *amount);
            }
            if classified.unlabeled > 0.0 {
                unlabeled.insert(period_key.clone(), classified.unlabeled);
            }
        }

        let mut datasets: Vec<ChartDataSet> = labels
            .iter()
            .filter(|l| {
                per_label
                    .get(&l.name)
                    .map(|e| !e.is_empty())
                    .unwrap_or(false)
            })
            .map(|l| ChartDataSet {
                label: l.name.clone(),
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(per_label.get(&l.name).cloned().unwrap_or_default())
                    .unwrap(),
            })
            .collect();
        if include_unlabeled && !unlabeled.is_empty() {
            datasets.push(ChartDataSet {
                label: "Unlabeled".to_string(),
                currency_symbol: currency_symbol.clone(),
                currency_code: currency_code.clone(),
                entries: serde_json::to_value(&unlabeled).unwrap(),
            });
        }

        let mut chart: Vec<ChartDataSet> = datasets;
        chart.sort_by(|a, b| {
            let sum_a = Self::sum_entries(&a.entries);
            let sum_b = Self::sum_entries(&b.entries);
            sum_b
                .partial_cmp(&sum_a)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        if let Ok(json) = serde_json::to_string(&chart) {
            self.cache.set_label_spend(
                &labels_json,
                start_date.as_deref(),
                end_date.as_deref(),
                period.as_deref(),
                &budget_names,
                account_ids.as_deref(),
                exclusions,
                include_unlabeled,
                json,
            );
        }

        Ok(chart)
    }

    /// Every transaction matching one label's category entries (OXI-48) —
    /// the drill-down behind the label aggregates. Same transaction
    /// pipeline as `get_label_spend_chart`: spent journals only, exclusion
    /// filtering, then per-label entry matching (whole-category and
    /// "Parent:Sub" semantics).
    ///
    /// Spend not charged to a budget (empty `budget_name`) is excluded by
    /// default, like the other label reports; pass `include_unbudgeted` to
    /// list it as well.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_label_transactions(
        &self,
        labels: Vec<Label>,
        label_id: &str,
        start_date: Option<String>,
        end_date: Option<String>,
        budget_names: Vec<String>,
        account_ids: Option<Vec<String>>,
        include_unbudgeted: bool,
        exclusions: &Exclusions,
    ) -> Result<LabelTransactions, String> {
        let Some(label) = labels.iter().find(|l| l.id == label_id) else {
            return Err("Label not found".to_string());
        };

        let labels_json = serde_json::to_string(&labels).unwrap_or_default();
        if let Some(cached_json) = self.cache.get_label_transactions(
            &labels_json,
            label_id,
            start_date.as_deref(),
            end_date.as_deref(),
            &budget_names,
            account_ids.as_deref(),
            exclusions,
            include_unbudgeted,
        ) {
            debug!("Cache hit for label transactions");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached label transactions: {}", e));
        }

        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.clone().unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();
        let budget_set: std::collections::HashSet<String> = budget_names.iter().cloned().collect();

        let mut transactions: Vec<LabelTransaction> = Vec::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for tx in &all_transactions {
            // Firefly III v6 list response shape: the wrapper's
            // "attributes" object holds the journal array plus group
            // metadata (e.g. "group_title"). The transaction description
            // is NOT on the wrapper — it is repeated on every journal of
            // the group, so it is read per journal below. The list
            // response carries no payee object either. Wrapper-level
            // values are kept only as defensive fallbacks.
            let attributes = tx.get("attributes");
            let group_payee = attributes
                .and_then(|a| a.get("payee"))
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
                .filter(|n| !n.trim().is_empty())
                .map(String::from);
            let group_description = attributes
                .and_then(|a| a.get("description"))
                .and_then(|d| d.as_str())
                .filter(|d| !d.trim().is_empty())
                .map(String::from);

            let Some(journals) = attributes
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            else {
                continue;
            };
            for journal in journals {
                if !is_journal_spent(journal, &selected_ids) {
                    continue;
                }
                if journal_is_excluded(exclusions, journal) {
                    continue;
                }
                let journal_budget = journal
                    .get("budget_name")
                    .and_then(|b| b.as_str())
                    .unwrap_or("");
                // Same rules as the other label reports: unbudgeted spend is
                // excluded unless explicitly requested, and a budgets[]
                // filter always requires spend charged to one of the
                // selected budgets.
                if (!include_unbudgeted && journal_budget.is_empty())
                    || (!budget_set.is_empty() && !budget_set.contains(journal_budget))
                {
                    continue;
                }
                let (Some(amount_str), Some(date)) = (
                    journal.get("amount").and_then(|a| a.as_str()),
                    journal.get("date").and_then(|d| d.as_str()),
                ) else {
                    continue;
                };
                let Ok(amount) = amount_str.parse::<f64>() else {
                    continue;
                };
                // Uncategorized spend can never match a label.
                let Some(full_category) = journal
                    .get("category_name")
                    .and_then(|c| c.as_str())
                    .filter(|c| !c.trim().is_empty())
                    .map(str::to_string)
                else {
                    continue;
                };
                if !label
                    .entries
                    .iter()
                    .any(|e| entry_matches(e, &full_category))
                {
                    continue;
                }

                transactions.push(LabelTransaction {
                    id: journal
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string(),
                    date: date.to_string(),
                    amount,
                    category: Some(full_category),
                    budget: if journal_budget.is_empty() {
                        None
                    } else {
                        Some(journal_budget.to_string())
                    },
                    payee: journal
                        .get("payee_name")
                        .and_then(|p| p.as_str())
                        .filter(|p| !p.trim().is_empty())
                        .map(String::from)
                        .or(group_payee.clone()),
                    description: journal
                        .get("description")
                        .and_then(|d| d.as_str())
                        .filter(|d| !d.trim().is_empty())
                        .map(String::from)
                        .or(group_description.clone()),
                    account: journal
                        .get("source_name")
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(String::from),
                    destination: journal
                        .get("destination_name")
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map(String::from),
                });

                if currency_symbol.is_none() {
                    currency_symbol = journal
                        .get("currency_symbol")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                    currency_code = journal
                        .get("currency_code")
                        .and_then(|c| c.as_str())
                        .map(String::from);
                }
            }
        }

        // Newest first; journal id as a stable tiebreaker for same-day rows.
        transactions.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.id.cmp(&b.id)));

        let total: f64 = transactions.iter().map(|t| t.amount.abs()).sum();

        let result = LabelTransactions {
            label: label.name.clone(),
            start: start.clone(),
            end,
            count: transactions.len(),
            total,
            currency_symbol,
            currency_code,
            transactions,
        };

        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_label_transactions(
                &labels_json,
                label_id,
                start_date.as_deref(),
                end_date.as_deref(),
                &budget_names,
                account_ids.as_deref(),
                exclusions,
                include_unbudgeted,
                json,
            );
        }

        Ok(result)
    }

    /// How a single budget's spend is composed of user-defined labels
    /// (see models/label.rs). Only journals assigned to `budget` in the
    /// period are considered.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_label_budget_composition(
        &self,
        labels: Vec<Label>,
        budget: String,
        start_date: Option<String>,
        end_date: Option<String>,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<LabelBudgetComposition, String> {
        use crate::models::label::{classify, composition_parts, matching_label_names};

        let labels_json = serde_json::to_string(&labels).unwrap_or_default();
        if let Some(cached_json) = self.cache.get_label_composition(
            &labels_json,
            &budget,
            start_date.as_deref(),
            end_date.as_deref(),
            account_ids.as_deref(),
            exclusions,
        ) {
            debug!("Cache hit for label budget composition");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached label composition: {}", e));
        }

        // Default to the current calendar month.
        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-01").to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();

        let mut items: Vec<(Option<String>, f64)> = Vec::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for tx in &all_transactions {
            let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            else {
                continue;
            };
            for journal in trans_arr {
                if !is_journal_spent(journal, &selected_ids) {
                    continue;
                }
                if journal_is_excluded(exclusions, journal) {
                    continue;
                }
                let journal_budget = journal
                    .get("budget_name")
                    .and_then(|b| b.as_str())
                    .unwrap_or("");
                if journal_budget != budget {
                    continue;
                }
                let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) else {
                    continue;
                };
                let Ok(amount) = amount_str.parse::<f64>() else {
                    continue;
                };
                let full_category = journal
                    .get("category_name")
                    .and_then(|c| c.as_str())
                    .filter(|c| !c.trim().is_empty())
                    .map(str::to_string);
                items.push((full_category, amount));

                if currency_symbol.is_none() {
                    currency_symbol = journal
                        .get("currency_symbol")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                    currency_code = journal
                        .get("currency_code")
                        .and_then(|c| c.as_str())
                        .map(String::from);
                }
            }
        }

        let classified = classify(&items, &labels);
        let parts = composition_parts(
            &labels,
            &classified.by_label,
            classified.total,
            classified.unlabeled,
        );

        // Per-category breakdown (full category name as stored on the journal).
        let mut by_category: std::collections::BTreeMap<String, f64> =
            std::collections::BTreeMap::new();
        for (category, amount) in &items {
            let name = category.as_deref().unwrap_or("Uncategorized").to_string();
            *by_category.entry(name).or_insert(0.0) += amount;
        }
        let labeled_total = if classified.total > classified.unlabeled {
            classified.total - classified.unlabeled
        } else {
            0.0
        };
        let by_category: Vec<LabelCategoryPart> = by_category
            .into_iter()
            .map(|(name, amount)| LabelCategoryPart {
                labels: matching_label_names(&name, &labels),
                category: name,
                amount,
                pct: if classified.total > 0.0 {
                    amount / classified.total * 100.0
                } else {
                    0.0
                },
            })
            .collect();
        let mut by_category = by_category;
        by_category.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let result = LabelBudgetComposition {
            budget: budget.clone(),
            start: start.clone(),
            end: end.clone(),
            total: classified.total,
            labeled: labeled_total,
            parts,
            by_category,
            currency_code,
            currency_symbol,
        };

        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_label_composition(
                &labels_json,
                &budget,
                start_date.as_deref(),
                end_date.as_deref(),
                account_ids.as_deref(),
                exclusions,
                json,
            );
        }

        Ok(result)
    }

    /// Every spend category of a period that matches no user label
    /// (see models/label.rs), across all budgets at once. When
    /// `budget_names` is non-empty only spend charged to those budgets is
    /// considered. Spend not charged to a budget (empty `budget_name`) is
    /// always excluded: labels are a lens over budgets, so unbudgeted spend
    /// would skew the report. Uses the same transaction pipeline as the
    /// other label reports.
    #[allow(clippy::too_many_arguments)]
    pub async fn get_unlabeled_categories(
        &self,
        labels: Vec<Label>,
        start_date: Option<String>,
        end_date: Option<String>,
        budget_names: Vec<String>,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<UnlabeledCategoriesReport, String> {
        use crate::models::label::unlabeled_report;

        let labels_json = serde_json::to_string(&labels).unwrap_or_default();
        if let Some(cached_json) = self.cache.get_label_unlabeled(
            &labels_json,
            start_date.as_deref(),
            end_date.as_deref(),
            &budget_names,
            account_ids.as_deref(),
            exclusions,
        ) {
            debug!("Cache hit for unlabeled categories");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached unlabeled categories: {}", e));
        }

        // Default to the current calendar month.
        let end = end_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date
            .clone()
            .unwrap_or_else(|| Utc::now().format("%Y-%m-01").to_string());

        let all_transactions = self
            .fetch_all_transactions(&start, &end, account_ids.as_ref(), None, None)
            .await?;

        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();
        let budget_set: std::collections::HashSet<String> = budget_names.iter().cloned().collect();

        let mut items: Vec<(Option<String>, f64, Option<String>)> = Vec::new();
        let mut currency_symbol: Option<String> = None;
        let mut currency_code: Option<String> = None;

        for tx in &all_transactions {
            let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            else {
                continue;
            };
            for journal in trans_arr {
                if !is_journal_spent(journal, &selected_ids) {
                    continue;
                }
                if journal_is_excluded(exclusions, journal) {
                    continue;
                }
                let journal_budget = journal
                    .get("budget_name")
                    .and_then(|b| b.as_str())
                    .unwrap_or("");
                // Spend not charged to a budget is always excluded: labels
                // are a lens over budgets, so unbudgeted spend would skew
                // the report.
                if journal_budget.is_empty()
                    || (!budget_set.is_empty() && !budget_set.contains(journal_budget))
                {
                    continue;
                }
                let Some(amount_str) = journal.get("amount").and_then(|a| a.as_str()) else {
                    continue;
                };
                let Ok(amount) = amount_str.parse::<f64>() else {
                    continue;
                };
                let full_category = journal
                    .get("category_name")
                    .and_then(|c| c.as_str())
                    .filter(|c| !c.trim().is_empty())
                    .map(str::to_string);
                items.push((full_category, amount, Some(journal_budget.to_string())));

                if currency_symbol.is_none() {
                    currency_symbol = journal
                        .get("currency_symbol")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                    currency_code = journal
                        .get("currency_code")
                        .and_then(|c| c.as_str())
                        .map(String::from);
                }
            }
        }

        let result = unlabeled_report(start, end, &items, &labels, currency_code, currency_symbol);

        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_label_unlabeled(
                &labels_json,
                start_date.as_deref(),
                end_date.as_deref(),
                &budget_names,
                account_ids.as_deref(),
                exclusions,
                json,
            );
        }

        Ok(result)
    }

    /// Calculate average cost per budget with configurable mode and account filtering.
    /// - LastNMonths: average monthly spend over the N complete calendar months
    ///   before the current month (the current month is not included)
    /// - PreviousYearSameMonth: spend from the same months in the previous year (YTD)
    #[allow(clippy::too_many_arguments)]
    pub async fn get_avg_cost(
        &self,
        budget_names: Vec<String>,
        mode: AvgCostMode,
        months_count: u32,
        account_ids: Option<Vec<String>>,
        target_month: Option<u32>,
        target_year: Option<i32>,
        exclusions: &Exclusions,
    ) -> Result<AvgCostResponse, String> {
        let now = Utc::now();
        let current_year = now.year();
        let current_month = now.month();

        // Use target month/year if provided, otherwise default to current
        let (use_year, use_month) = match (&mode, target_year, target_month) {
            (AvgCostMode::PreviousYearSameMonth, Some(y), Some(m)) => (y, m),
            (AvgCostMode::PreviousYearSameMonth, None, None) => (current_year - 1, current_month),
            (_, _, _) => (current_year, current_month),
        };

        // Determine date range based on mode. For LastNMonths the window is the
        // N complete calendar months before the current month (the current
        // month is excluded).
        let (start_date, end_date, data_period_months, expected_months) = match &mode {
            AvgCostMode::LastNMonths => {
                let n = months_count.clamp(1, 24);
                // Go back N months manually
                let mut year = current_year;
                let mut month = current_month as i32;
                for _ in 0..n {
                    month -= 1;
                    if month < 1 {
                        month = 12;
                        year -= 1;
                    }
                }
                let start_year = year;
                let start_month = month as u32;
                let start = chrono::NaiveDate::from_ymd_opt(start_year, start_month, 1)
                    .ok_or_else(|| "Failed to compute start date".to_string())?
                    .format("%Y-%m-%d")
                    .to_string();
                // End: last day of the previous month (current month excluded)
                let (end_year, end_month) = if current_month == 1 {
                    (current_year - 1, 12)
                } else {
                    (current_year, current_month - 1)
                };
                let (next_year, next_month) = if end_month == 12 {
                    (end_year + 1, 1)
                } else {
                    (end_year, end_month + 1)
                };
                let end = chrono::NaiveDate::from_ymd_opt(next_year, next_month, 1)
                    .ok_or_else(|| "Failed to compute end date".to_string())?
                    - chrono::Duration::days(1);
                let end_str = end.format("%Y-%m-%d").to_string();
                // The N complete months from the start month to the previous month
                let mut expected: Vec<(i32, u32)> = Vec::with_capacity(n as usize);
                let (mut ey, mut em) = (start_year, start_month);
                for _ in 0..n {
                    expected.push((ey, em));
                    if em == 12 {
                        ey += 1;
                        em = 1;
                    } else {
                        em += 1;
                    }
                }
                (start, end_str, n, Some(expected))
            }
            AvgCostMode::PreviousYearSameMonth => {
                // Show only the specified month from the target year
                let start = chrono::NaiveDate::from_ymd_opt(use_year, use_month, 1)
                    .ok_or_else(|| "Failed to compute start date".to_string())?
                    .format("%Y-%m-%d")
                    .to_string();
                // Last day of that month
                let next_month = use_month + 1;
                let (end_year, end_month) = if next_month > 12 {
                    (use_year + 1, 1)
                } else {
                    (use_year, next_month)
                };
                let end = chrono::NaiveDate::from_ymd_opt(end_year, end_month, 1)
                    .ok_or_else(|| "Failed to compute end date".to_string())?
                    - chrono::Duration::days(1);
                let end_str = end.format("%Y-%m-%d").to_string();
                (start, end_str, 1, None)
            }
        };

        // Fetch budget spent history for the date range with monthly granularity
        let spent_history = self
            .get_budget_spent_history(
                Some(start_date.clone()),
                Some(end_date.clone()),
                Some("1M".to_string()),
                account_ids.clone(),
                exclusions,
            )
            .await?;

        let month_labels = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];

        // Build per-budget results
        let mut results: Vec<AvgCostBudget> = Vec::new();

        for dataset in &spent_history {
            // Skip excluded budgets entirely
            if exclusions.is_budget_excluded(&dataset.label) {
                continue;
            }

            // Filter by budget names if specified
            if !budget_names.is_empty() && !budget_names.contains(&dataset.label) {
                continue;
            }

            let entries = match &dataset.entries {
                serde_json::Value::Object(map) => map,
                _ => continue,
            };

            // Extract monthly data points: parse date keys and amounts
            let mut monthly_points: Vec<(i32, u32, String, f64)> = Vec::new();
            for (date_key, value) in entries {
                // Date keys are in format "2026-01-01T00:00:00+00:00" or "2026-01-31T..."
                if date_key.len() < 7 {
                    continue;
                }
                let year_str = &date_key[..4];
                let month_str = &date_key[5..7];
                let year = year_str.parse::<i32>().unwrap_or(0);
                let month = month_str.parse::<u32>().unwrap_or(0);
                if year == 0 || month == 0 || month > 12 {
                    continue;
                }
                let amount = value
                    .as_f64()
                    .or_else(|| value.as_str().and_then(|s| s.parse::<f64>().ok()))
                    .unwrap_or(0.0);
                let label = format!("{} {}", month_labels[(month - 1) as usize], year);
                monthly_points.push((year, month, label, amount));
            }

            // Sort by date
            monthly_points.sort_by_key(|(y, m, _, _)| (*y as u64) * 100 + (*m as u64));

            // Build labels + amounts. For LastNMonths use the N expected months,
            // defaulting missing months to 0 so the series always has N points.
            let (labels, amounts): (Vec<String>, Vec<f64>) = match &expected_months {
                Some(expected) => {
                    let mut labels = Vec::with_capacity(expected.len());
                    let mut amounts = Vec::with_capacity(expected.len());
                    for (ey, em) in expected {
                        let amount = monthly_points
                            .iter()
                            .find(|(py, pm, _, _)| py == ey && pm == em)
                            .map(|(_, _, _, a)| *a)
                            .unwrap_or(0.0);
                        labels.push(format!("{} {}", month_labels[(*em - 1) as usize], ey));
                        amounts.push(amount);
                    }
                    (labels, amounts)
                }
                None => (
                    monthly_points
                        .iter()
                        .map(|(_, _, l, _)| l.clone())
                        .collect(),
                    monthly_points.iter().map(|(_, _, _, a)| *a).collect(),
                ),
            };

            let monthly_data: Vec<AvgCostMonthlyPoint> = labels
                .iter()
                .zip(amounts.iter())
                .map(|(label, amount)| AvgCostMonthlyPoint {
                    label: label.clone(),
                    amount: *amount,
                })
                .collect();

            let total: f64 = amounts.iter().sum();
            let count = amounts.len() as f64;
            let average = if count > 0.0 { total / count } else { 0.0 };
            let min_spend = amounts.iter().copied().fold(f64::MAX, f64::min);
            let max_spend = amounts.iter().copied().fold(0.0_f64, f64::max);

            results.push(AvgCostBudget {
                budget_name: dataset.label.clone(),
                mode: mode.clone(),
                months_count: data_period_months,
                monthly_data,
                average_cost: average,
                total_spend: total,
                min_spend: if count > 0.0 { min_spend } else { 0.0 },
                max_spend: if count > 0.0 { max_spend } else { 0.0 },
                currency_symbol: dataset.currency_symbol.clone(),
                currency_code: dataset.currency_code.clone(),
            });
        }

        // Add all-zero rows for requested budgets that have no dataset at all,
        // so every requested (non-excluded) budget appears in the result.
        if let Some(expected) = &expected_months {
            let mut produced: std::collections::HashSet<String> =
                results.iter().map(|r| r.budget_name.clone()).collect();
            for name in budget_names
                .iter()
                .filter(|name| !exclusions.is_budget_excluded(name))
            {
                if !produced.insert(name.clone()) {
                    continue;
                }
                let monthly_data: Vec<AvgCostMonthlyPoint> = expected
                    .iter()
                    .map(|(ey, em)| AvgCostMonthlyPoint {
                        label: format!("{} {}", month_labels[(*em - 1) as usize], ey),
                        amount: 0.0,
                    })
                    .collect();
                results.push(AvgCostBudget {
                    budget_name: name.clone(),
                    mode: mode.clone(),
                    months_count: data_period_months,
                    monthly_data,
                    average_cost: 0.0,
                    total_spend: 0.0,
                    min_spend: 0.0,
                    max_spend: 0.0,
                    currency_symbol: None,
                    currency_code: None,
                });
            }
        }

        // Sort by average cost descending
        results.sort_by(|a, b| {
            b.average_cost
                .partial_cmp(&a.average_cost)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        debug!(
            "avg_cost: {} budgets, mode={:?}, months={}, range={} to {}",
            results.len(),
            mode,
            months_count,
            start_date,
            end_date
        );

        let (resp_target_month, resp_target_year) = match &mode {
            AvgCostMode::PreviousYearSameMonth => (Some(use_month), Some(use_year)),
            _ => (None, None),
        };

        Ok(AvgCostResponse {
            budgets: results,
            mode,
            months_count: data_period_months,
            start_date,
            end_date,
            target_month: resp_target_month,
            target_year: resp_target_year,
        })
    }

    /// Calculate Sankey flow data for selected source accounts.
    /// Flow types:
    /// - Budget: groups withdrawals by budget assignment
    /// - Category: groups withdrawals by main category (before ":")
    /// - Subcategory: groups withdrawals by full "Parent > Subcat" name
    /// - Destination: groups all transactions by destination account name
    #[allow(clippy::too_many_arguments)]
    pub async fn get_sankey_flows(
        &self,
        account_ids: Vec<String>,
        flow_type: SankeyFlowType,
        start_date: Option<String>,
        end_date: Option<String>,
        categories: Option<Vec<String>>,
        subcategories: Option<Vec<String>>,
        budgets: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<SankeyFlowData, String> {
        let end = end_date.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
        let start = start_date.unwrap_or_else(|| {
            (Utc::now() - Duration::days(365))
                .format("%Y-%m-%d")
                .to_string()
        });

        // Check cache first
        if let Some(cached_json) = self.cache.get_sankey_flow(
            &account_ids,
            &flow_type,
            Some(&start),
            Some(&end),
            exclusions,
        ) {
            debug!("Cache hit for sankey flow");
            return serde_json::from_str(&cached_json)
                .map_err(|e| format!("Failed to deserialize cached sankey flow: {}", e));
        }

        let all_transactions = self
            .fetch_all_transactions(&start, &end, Some(&account_ids), None, None)
            .await?;

        let flow_type_label = match &flow_type {
            SankeyFlowType::Budget => "budget".to_string(),
            SankeyFlowType::Category => "category".to_string(),
            SankeyFlowType::Subcategory => "subcategory".to_string(),
            SankeyFlowType::Destination => "destination".to_string(),
        };

        // Flatten transactions into journal entries
        let mut all_journals: Vec<serde_json::Value> = Vec::new();
        for tx in &all_transactions {
            if let Some(trans_arr) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            {
                for journal in trans_arr {
                    all_journals.push(journal.clone());
                }
            }
        }

        let links = match &flow_type {
            SankeyFlowType::Destination => {
                self.aggregate_sankey_destination(&all_journals, &account_ids, exclusions)
            }
            SankeyFlowType::Budget => self.aggregate_sankey_budget(
                &all_journals,
                &account_ids,
                budgets.as_ref(),
                exclusions,
            ),
            SankeyFlowType::Category => self.aggregate_sankey_category(
                &all_journals,
                &account_ids,
                categories.as_ref(),
                exclusions,
            ),
            SankeyFlowType::Subcategory => self.aggregate_sankey_subcategory(
                &all_journals,
                &account_ids,
                subcategories.as_ref(),
                exclusions,
            ),
        };

        // Extract currency from the transaction list
        let (currency_symbol, currency_code) =
            Self::get_currency_from_transaction_list(&all_transactions);

        let total: f64 = links.iter().map(|l| l.amount).sum();

        let result = SankeyFlowData {
            nodes: Vec::new(), // populated by frontend from unique names
            links,
            total,
            currency_symbol,
            currency_code,
            flow_type: flow_type_label,
        };

        // Cache the result
        if let Ok(json) = serde_json::to_string(&result) {
            self.cache.set_sankey_flow(
                &account_ids,
                &flow_type,
                start.clone(),
                end.clone(),
                exclusions,
                json,
            );
        }

        Ok(result)
    }

    /// Aggregate for "destination" flow type: all transaction types grouped by destination account.
    fn aggregate_sankey_destination(
        &self,
        journals: &[serde_json::Value],
        source_account_ids: &[String],
        exclusions: &Exclusions,
    ) -> Vec<SankeyLink> {
        let source_set: std::collections::HashSet<String> =
            source_account_ids.iter().cloned().collect();
        self.aggregate_sankey_by_names(journals, &source_set, |journal, source_set| {
            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                return None;
            }
            let source_id = journal
                .get("source_id")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            if !source_set.contains(source_id) {
                return None;
            }
            let source_name = journal
                .get("source_name")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            let dest_name = journal
                .get("destination_name")
                .and_then(|d| d.as_str())
                .unwrap_or("");
            if dest_name.is_empty() || source_name.is_empty() {
                return None;
            }
            let amount = journal
                .get("amount")
                .and_then(|a| a.as_str())
                .unwrap_or("0")
                .parse::<f64>()
                .unwrap_or(0.0);
            Some((source_name.to_string(), dest_name.to_string(), amount))
        })
    }

    /// Aggregate for "budget" flow type: spent transactions grouped by budget name.
    /// Includes withdrawals and transfers from selected accounts to non-selected destinations.
    fn aggregate_sankey_budget(
        &self,
        journals: &[serde_json::Value],
        source_account_ids: &[String],
        budget_filter: Option<&Vec<String>>,
        exclusions: &Exclusions,
    ) -> Vec<SankeyLink> {
        let source_set: std::collections::HashSet<String> =
            source_account_ids.iter().cloned().collect();
        let budget_set: Option<std::collections::HashSet<&str>> =
            budget_filter.map(|v| v.iter().map(|s| s.as_str()).collect());
        self.aggregate_sankey_by_names(journals, &source_set, |journal, ss| {
            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                return None;
            }
            if !is_journal_spent(journal, ss) {
                return None;
            }
            let source_name = journal
                .get("source_name")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            if source_name.is_empty() {
                return None;
            }
            let budget_name = journal
                .get("budget_name")
                .and_then(|b| b.as_str())
                .unwrap_or("Unbudgeted");
            if let Some(ref set) = budget_set {
                if !set.contains(budget_name) {
                    return None;
                }
            }
            let amount = journal
                .get("amount")
                .and_then(|a| a.as_str())
                .unwrap_or("0")
                .parse::<f64>()
                .unwrap_or(0.0);
            Some((source_name.to_string(), budget_name.to_string(), amount))
        })
    }

    /// Aggregate for "category" flow type: spent transactions grouped by main category (before ":").
    /// Includes withdrawals and transfers from selected accounts to non-selected destinations.
    fn aggregate_sankey_category(
        &self,
        journals: &[serde_json::Value],
        source_account_ids: &[String],
        category_filter: Option<&Vec<String>>,
        exclusions: &Exclusions,
    ) -> Vec<SankeyLink> {
        let source_set: std::collections::HashSet<String> =
            source_account_ids.iter().cloned().collect();
        let cat_set: Option<std::collections::HashSet<&str>> =
            category_filter.map(|v| v.iter().map(|s| s.as_str()).collect());
        self.aggregate_sankey_by_names(journals, &source_set, |journal, ss| {
            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                return None;
            }
            if !is_journal_spent(journal, ss) {
                return None;
            }
            let source_name = journal
                .get("source_name")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            if source_name.is_empty() {
                return None;
            }
            let full_category = journal
                .get("category_name")
                .and_then(|c| c.as_str())
                .unwrap_or("");
            let parts: Vec<&str> = full_category.splitn(2, ':').collect();
            let cat_name = if parts[0].trim().is_empty() {
                "Uncategorized"
            } else {
                parts[0].trim()
            };
            if let Some(ref set) = cat_set {
                if !set.contains(cat_name) {
                    return None;
                }
            }
            let amount = journal
                .get("amount")
                .and_then(|a| a.as_str())
                .unwrap_or("0")
                .parse::<f64>()
                .unwrap_or(0.0);
            Some((source_name.to_string(), cat_name.to_string(), amount))
        })
    }

    /// Aggregate for "subcategory" flow type: spent transactions grouped by "Parent > Subcat".
    /// Includes withdrawals and transfers from selected accounts to non-selected destinations.
    fn aggregate_sankey_subcategory(
        &self,
        journals: &[serde_json::Value],
        source_account_ids: &[String],
        subcategory_filter: Option<&Vec<String>>,
        exclusions: &Exclusions,
    ) -> Vec<SankeyLink> {
        let source_set: std::collections::HashSet<String> =
            source_account_ids.iter().cloned().collect();
        let subcat_set: Option<std::collections::HashSet<&str>> =
            subcategory_filter.map(|v| v.iter().map(|s| s.as_str()).collect());
        self.aggregate_sankey_by_names(journals, &source_set, |journal, ss| {
            // Drop journals whose category or budget is entirely excluded
            if journal_is_excluded(exclusions, journal) {
                return None;
            }
            if !is_journal_spent(journal, ss) {
                return None;
            }
            let source_name = journal
                .get("source_name")
                .and_then(|s| s.as_str())
                .unwrap_or("");
            if source_name.is_empty() {
                return None;
            }
            let full_category = journal
                .get("category_name")
                .and_then(|c| c.as_str())
                .unwrap_or("");
            let parts: Vec<&str> = full_category.splitn(2, ':').collect();
            let parent = if parts[0].trim().is_empty() {
                "Uncategorized"
            } else {
                parts[0].trim()
            };
            let subcat = if parts.len() > 1 && !parts[1].trim().is_empty() {
                parts[1].trim()
            } else {
                "Other"
            };
            let cat_name = format!("{} > {}", parent, subcat);
            if let Some(ref set) = subcat_set {
                if !set.contains(&cat_name.as_str()) {
                    return None;
                }
            }
            let amount = journal
                .get("amount")
                .and_then(|a| a.as_str())
                .unwrap_or("0")
                .parse::<f64>()
                .unwrap_or(0.0);
            Some((source_name.to_string(), cat_name.to_string(), amount))
        })
    }

    /// Generic aggregator: iterate journals, apply selector, aggregate by (source, target) name.
    fn aggregate_sankey_by_names<F>(
        &self,
        journals: &[serde_json::Value],
        source_set: &std::collections::HashSet<String>,
        selector: F,
    ) -> Vec<SankeyLink>
    where
        F: Fn(
            &serde_json::Value,
            &std::collections::HashSet<String>,
        ) -> Option<(String, String, f64)>,
    {
        let mut links_map: std::collections::HashMap<(String, String), f64> =
            std::collections::HashMap::new();

        for journal in journals {
            if let Some((source, target, amount)) = selector(journal, source_set) {
                let key = (source, target);
                let entry = links_map.entry(key).or_insert(0.0);
                *entry += amount;
            }
        }

        let mut links: Vec<SankeyLink> = links_map
            .into_iter()
            .map(|((source, target), amount)| SankeyLink {
                source,
                target,
                amount,
            })
            .collect();

        links.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        links
    }

    // ── Monthly summary ──────────────────────────────────────────────────

    /// Build the Monthly Summary for a calendar month.
    ///
    /// All transaction-derived figures (totals, budget spend, categories,
    /// daily series, 12-month trend, previous-month comparison, top
    /// expenses) are aggregated in one pass over one transaction set with
    /// the same account/exclusion filters, so they always agree with each
    /// other: budget spend + unbudgeted = categories = total spending.
    /// Budget limits come from Firefly III's budget-limit endpoint; net
    /// worth from the account overview chart (asset balances plus liability
    /// balances, where debt balances are negative).
    ///
    /// `month` is 1-12; future months are rejected. Sub-sections that fail
    /// to load (budgets, limits, net worth) degrade gracefully: the affected
    /// fields are left empty and the problem is reported in `warnings`, so
    /// the page can still show what loaded.
    ///
    /// `account_ids` restricts the summary to the given accounts;
    /// `excluded_account_ids` drops every transaction that touches one of
    /// the listed accounts (on either side). When both are given, the
    /// exclusions win. The filter applies to everything derived from
    /// transactions; budget limits and net worth are whole-of-household
    /// metrics and are not affected.
    pub async fn get_month_summary(
        &self,
        year: i32,
        month: u32,
        account_ids: Option<Vec<String>>,
        excluded_account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Result<MonthSummary, String> {
        let (month_start, month_end, days_in_month) = month_range(year, month)?;
        let today = Utc::now().date_naive();
        if month_start > today {
            return Err(format!("Month {}-{:02} is in the future", year, month));
        }
        let is_current = today.year() == year && today.month() == month;
        let effective_end = if is_current { today } else { month_end };
        let days_elapsed: u32 = if is_current {
            today.day()
        } else {
            days_in_month
        };

        let fmt = |d: &NaiveDate| d.format("%Y-%m-%d").to_string();
        let start = fmt(&month_start);
        let end = fmt(&effective_end);

        if let Some(cached) = self.cache.get_month_summary(
            year,
            month,
            &end,
            account_ids.as_deref(),
            excluded_account_ids.as_deref(),
            exclusions,
        ) {
            debug!("Cache hit for month summary {}-{:02}", year, month);
            return serde_json::from_str(&cached)
                .map_err(|e| format!("Failed to deserialize cached month summary: {}", e));
        }

        // Previous month, compared over the same days for a partial month.
        let (py, pm) = shift_months(year, month, -1);
        let (prev_start, prev_end, prev_days) = month_range(py, pm)?;
        let comparison_days = comparison_window_days(is_current, days_elapsed, prev_days);
        let cmp_end = prev_start + Duration::days(comparison_days as i64 - 1);

        // Trailing 12-month trend window (selected month last).
        let (ty, tm) = shift_months(year, month, -11);
        let (trend_start, _, _) = month_range(ty, tm)?;

        // Net worth from the last day of the previous month, so the delta
        // includes changes made on the 1st.
        let nw_start = month_start - Duration::days(1);
        let trend_start_s = fmt(&trend_start);

        // One transaction fetch covers the selected month, the previous
        // month and the trend, all ending at `effective_end`: every
        // transaction-derived figure (totals, budgets, categories, daily
        // series, trend, top expenses) comes from the same journals with
        // the same classification, so they always agree with each other.
        // (Future-dated journals of the current month are not counted.)
        let (txs_r, budgets_r, limits_r, nw_r, accts_r) = tokio::join!(
            self.fetch_all_transactions(
                &trend_start_s,
                &end,
                account_ids.as_ref(),
                None,
                excluded_account_ids.as_deref(),
            ),
            self.get_budgets(None, None),
            self.get_budget_limits(Some(start.clone()), Some(end.clone())),
            self.get_net_worth(
                Some(fmt(&nw_start)),
                Some(end.clone()),
                Some("1D".to_string()),
            ),
            self.get_accounts(None),
        );

        let txs = txs_r.map_err(|e| format!("Failed to load transactions: {}", e))?;
        let mut warnings: Vec<String> = Vec::new();

        let account_names: std::collections::HashMap<String, String> = match accts_r {
            Ok(list) => list.into_iter().map(|a| (a.id, a.name)).collect(),
            Err(_) => std::collections::HashMap::new(),
        };
        let selected_ids: std::collections::HashSet<String> = account_ids
            .as_ref()
            .map(|ids| ids.iter().cloned().collect())
            .unwrap_or_default();
        let non_empty = |j: &serde_json::Value, field: &str| -> Option<String> {
            j.get(field)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(String::from)
        };
        let account_name = |j: &serde_json::Value, name_field: &str, id_field: &str| {
            non_empty(j, name_field).or_else(|| {
                j.get(id_field)
                    .and_then(|v| v.as_str())
                    .and_then(|id| account_names.get(id).cloned())
            })
        };

        let days = days_elapsed as usize;
        let mut daily_earned = vec![0.0; days];
        let mut daily_spent = vec![0.0; days];
        let mut earned_total = 0.0;
        let mut spent_total = 0.0;
        let mut spent_count = 0usize;
        let (mut prev_full_e, mut prev_full_s) = (0.0, 0.0);
        let (mut prev_cmp_e, mut prev_cmp_s) = (0.0, 0.0);
        let mut trend_e: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
        let mut trend_s: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
        let mut category_totals: std::collections::HashMap<String, (f64, usize)> =
            std::collections::HashMap::new();
        let mut prev_category_totals: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        let mut spent_by_budget_id: std::collections::HashMap<String, (f64, Option<String>)> =
            std::collections::HashMap::new();
        let mut spent_by_budget_name: std::collections::HashMap<String, f64> =
            std::collections::HashMap::new();
        let mut unbudgeted = 0.0;
        let mut tops: Vec<MonthTopExpense> = Vec::new();
        let mut currency_codes: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        let mut currency = MonthCurrency::default();

        for tx in &txs {
            let Some(journals) = tx
                .get("attributes")
                .and_then(|a| a.get("transactions"))
                .and_then(|t| t.as_array())
            else {
                continue;
            };
            for j in journals {
                if journal_is_excluded(exclusions, j) {
                    continue;
                }
                let is_earned = journal_counts_earned(j, &selected_ids);
                let is_spent = journal_counts_spent(j, &selected_ids);
                if !is_earned && !is_spent {
                    continue;
                }
                let Some(amount) = j
                    .get("amount")
                    .and_then(|a| a.as_str())
                    .and_then(|s| s.parse::<f64>().ok())
                    .map(f64::abs)
                else {
                    continue;
                };
                let Some(date) = j
                    .get("date")
                    .and_then(|d| d.as_str())
                    .and_then(parse_tx_date)
                    .map(|dt| dt.date())
                else {
                    continue;
                };
                if date < trend_start || date > effective_end {
                    continue;
                }

                let month_key = date.format("%Y-%m").to_string();
                let category = non_empty(j, "category_name");
                if is_earned {
                    *trend_e.entry(month_key).or_insert(0.0) += amount;
                } else {
                    *trend_s.entry(month_key).or_insert(0.0) += amount;
                }

                if date >= prev_start && date <= prev_end {
                    let in_window = date <= cmp_end;
                    if is_earned {
                        prev_full_e += amount;
                        if in_window {
                            prev_cmp_e += amount;
                        }
                    } else {
                        prev_full_s += amount;
                        if in_window {
                            prev_cmp_s += amount;
                            let name = category.clone().unwrap_or_else(|| "Uncategorized".into());
                            *prev_category_totals.entry(name).or_insert(0.0) += amount;
                        }
                    }
                    continue;
                }
                if date < month_start {
                    continue;
                }

                // Selected month.
                if let Some(code) = non_empty(j, "currency_code") {
                    if currency.code.is_none() {
                        currency.code = Some(code.clone());
                        currency.symbol = non_empty(j, "currency_symbol");
                    }
                    currency_codes.insert(code);
                }
                let day_idx = (date.day() as usize)
                    .saturating_sub(1)
                    .min(days.saturating_sub(1));
                if is_earned {
                    earned_total += amount;
                    if days > 0 {
                        daily_earned[day_idx] += amount;
                    }
                    continue;
                }

                spent_total += amount;
                spent_count += 1;
                if days > 0 {
                    daily_spent[day_idx] += amount;
                }
                let cat_name = category.clone().unwrap_or_else(|| "Uncategorized".into());
                let entry = category_totals.entry(cat_name).or_insert((0.0, 0));
                entry.0 += amount;
                entry.1 += 1;

                let budget_name = non_empty(j, "budget_name");
                match (non_empty(j, "budget_id"), &budget_name) {
                    (Some(id), name) => {
                        let entry = spent_by_budget_id.entry(id).or_insert((0.0, None));
                        entry.0 += amount;
                        if entry.1.is_none() {
                            entry.1 = name.clone();
                        }
                    }
                    (None, Some(name)) => {
                        *spent_by_budget_name.entry(name.clone()).or_insert(0.0) += amount
                    }
                    (None, None) => unbudgeted += amount,
                }

                tops.push(MonthTopExpense {
                    date: date.format("%Y-%m-%d").to_string(),
                    description: j
                        .get("description")
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .to_string(),
                    category,
                    budget: budget_name,
                    amount,
                    account: account_name(j, "destination_name", "destination_id"),
                    source: account_name(j, "source_name", "source_id"),
                });
            }
        }

        if currency_codes.len() > 1 {
            warnings.push(format!(
                "Transactions in several currencies ({}) are added up as-is, without conversion",
                currency_codes.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }

        // ── Daily series ─────────────────────────────────────────────────
        let daily_dates: Vec<String> = (0..days)
            .map(|i| fmt(&(month_start + Duration::days(i as i64))))
            .collect();
        let daily_cumulative: Vec<f64> = daily_spent
            .iter()
            .scan(0.0, |acc, v| {
                *acc += v;
                Some(*acc)
            })
            .collect();

        // ── Categories ───────────────────────────────────────────────────
        let mut categories: Vec<MonthCategory> = category_totals
            .into_iter()
            .map(|(name, (amount, count))| MonthCategory {
                pct: if spent_total > 0.0 {
                    amount / spent_total * 100.0
                } else {
                    0.0
                },
                prev_amount: Some(prev_category_totals.get(&name).copied().unwrap_or(0.0)),
                name,
                amount,
                count,
            })
            .collect();
        categories.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.cmp(&b.name))
        });

        // ── Budgets ──────────────────────────────────────────────────────
        let limits = match limits_r {
            Ok(v) => v,
            Err(e) => {
                warnings.push(format!("Budget limits unavailable: {}", e));
                Vec::new()
            }
        };

        let mut budget_rows: Vec<MonthBudget> = Vec::new();
        let mut budget_totals = MonthBudgetTotals {
            unbudgeted,
            ..Default::default()
        };
        let mut push_budget =
            |rows: &mut Vec<MonthBudget>, id: String, name: String, spent: f64| {
                // Prefer a limit whose period starts with this month, otherwise
                // any limit overlapping it.
                let limit = limits
                    .iter()
                    .find(|l| !id.is_empty() && l.budget_id == id && l.period_start == start)
                    .or_else(|| {
                        limits.iter().find(|l| {
                            !id.is_empty()
                                && l.budget_id == id
                                && l.period_start <= end
                                && (l.period_end.is_empty() || l.period_end >= start)
                        })
                    })
                    .map(|l| l.amount)
                    .filter(|l| *l > 0.0);
                let pct_of_limit = limit.map(|l| spent / l * 100.0);
                let projected = if is_current {
                    project_full_month(spent, days_elapsed, days_in_month)
                } else {
                    None
                };
                let status = budget_status(spent, limit, projected);

                budget_totals.count += 1;
                budget_totals.spent += spent;
                if let Some(l) = limit {
                    budget_totals.with_limit += 1;
                    budget_totals.limited += l;
                    budget_totals.limited_spent += spent;
                }
                if status == "over" {
                    budget_totals.over_count += 1;
                }
                rows.push(MonthBudget {
                    id,
                    name,
                    spent,
                    limit,
                    pct_of_limit,
                    projected,
                    status,
                    currency_code: currency.code.clone(),
                    currency_symbol: currency.symbol.clone(),
                });
            };

        match budgets_r {
            Ok(budgets) => {
                for b in &budgets {
                    if exclusions.is_budget_excluded(&b.name) {
                        continue;
                    }
                    let spent = spent_by_budget_id.remove(&b.id).map_or(0.0, |(a, _)| a)
                        + spent_by_budget_name.remove(&b.name).unwrap_or(0.0);
                    let has_limit = limits.iter().any(|l| l.budget_id == b.id);
                    // Inactive budgets only matter when they still carry spend.
                    if !b.active && spent == 0.0 && !has_limit {
                        continue;
                    }
                    push_budget(&mut budget_rows, b.id.clone(), b.name.clone(), spent);
                }
            }
            Err(e) => warnings.push(format!("Budgets unavailable: {}", e)),
        }
        // Spend on budgets the budget list does not know about (deleted, or
        // the list failed to load) is still budgeted spend: keep it visible.
        let mut leftovers: Vec<(String, String, f64)> = spent_by_budget_id
            .into_iter()
            .map(|(id, (amount, name))| {
                let name = name.unwrap_or_else(|| format!("Budget #{}", id));
                (id, name, amount)
            })
            .chain(
                spent_by_budget_name
                    .into_iter()
                    .map(|(name, amount)| (String::new(), name, amount)),
            )
            .collect();
        leftovers.sort_by(|a, b| a.1.cmp(&b.1));
        for (id, name, amount) in leftovers {
            push_budget(&mut budget_rows, id, name, amount);
        }

        // Worst first: over > warning > ok > no-limit, then by percentage
        // of limit (most used first), then by spend.
        let rank = |s: &str| match s {
            "over" => 0,
            "warning" => 1,
            "ok" => 2,
            _ => 3,
        };
        budget_rows.sort_by(|a, b| {
            rank(&a.status)
                .cmp(&rank(&b.status))
                .then_with(|| {
                    let pa = a.pct_of_limit.unwrap_or(f64::MIN);
                    let pb = b.pct_of_limit.unwrap_or(f64::MIN);
                    pb.partial_cmp(&pa).unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| {
                    b.spent
                        .partial_cmp(&a.spent)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });

        // ── Net worth ────────────────────────────────────────────────────
        let (net_worth, net_worth_delta) = match nw_r {
            Ok(line) => {
                let mut entries = line
                    .first()
                    .map(|d| parse_chart_entries(&d.entries))
                    .unwrap_or_default();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                match (entries.first(), entries.last()) {
                    (Some(first), Some(last)) => (Some(last.1), Some(last.1 - first.1)),
                    _ => (None, None),
                }
            }
            Err(e) => {
                warnings.push(format!("Net worth unavailable: {}", e));
                (None, None)
            }
        };

        // ── Top expenses ─────────────────────────────────────────────────
        tops.sort_by(|a, b| {
            b.amount
                .partial_cmp(&a.amount)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.date.cmp(&a.date))
        });
        tops.truncate(10);

        // ── 12-month trend ───────────────────────────────────────────────
        let mut trend_labels = Vec::new();
        let mut trend_earned = Vec::new();
        let mut trend_spent = Vec::new();
        for i in 0..12i64 {
            let (yy, mm) = shift_months(year, month, i - 11);
            let label = format!("{}-{:02}", yy, mm);
            trend_earned.push(trend_e.get(&label).copied().unwrap_or(0.0));
            trend_spent.push(trend_s.get(&label).copied().unwrap_or(0.0));
            trend_labels.push(label);
        }

        let net = earned_total - spent_total;
        let savings_rate = if earned_total > 0.0 {
            Some(net / earned_total * 100.0)
        } else {
            None
        };

        let summary = MonthSummary {
            year,
            month,
            start_date: start.clone(),
            end_date: fmt(&month_end),
            is_current_month: is_current,
            totals: MonthTotals {
                earned: earned_total,
                spent: spent_total,
                net,
                savings_rate,
                days_in_month,
                days_elapsed,
                daily_average_spent: if days_elapsed > 0 {
                    spent_total / days_elapsed as f64
                } else {
                    0.0
                },
                prev_month_earned: Some(prev_full_e),
                prev_month_spent: Some(prev_full_s),
                prev_month_net: Some(prev_full_e - prev_full_s),
                prev_period_earned: Some(prev_cmp_e),
                prev_period_spent: Some(prev_cmp_s),
                prev_period_net: Some(prev_cmp_e - prev_cmp_s),
                comparison_days: Some(comparison_days),
                earned_delta_pct: pct_change(earned_total, Some(prev_cmp_e)),
                spent_delta_pct: pct_change(spent_total, Some(prev_cmp_s)),
                projected_spent: if is_current {
                    project_full_month(spent_total, days_elapsed, days_in_month)
                } else {
                    None
                },
                spent_count,
                net_worth,
                net_worth_delta,
            },
            budgets: budget_rows,
            budget_totals,
            categories,
            daily: MonthDaily {
                dates: daily_dates,
                earned: daily_earned,
                spent: daily_spent,
                cumulative_spent: daily_cumulative,
            },
            trend_12m: MonthTrend {
                labels: trend_labels,
                earned: trend_earned,
                spent: trend_spent,
            },
            top_expenses: tops,
            currency,
            warnings,
        };

        // Only cache complete results: a partial load (warnings) should be
        // retried on the next request.
        if summary
            .warnings
            .iter()
            .all(|w| w.starts_with("Transactions in several"))
        {
            if let Ok(json) = serde_json::to_string(&summary) {
                self.cache.set_month_summary(
                    year,
                    month,
                    &end,
                    account_ids.as_deref(),
                    excluded_account_ids.as_deref(),
                    exclusions,
                    json,
                );
            }
        }

        Ok(summary)
    }
}

/// Parse chart entries into (date, value) pairs.
/// Handles both Firefly III entry formats:
/// - Object: {"2026-01-01T00:00:00+00:00": "5000", ...}
/// - Array: [{key: "2026-01-01", value: "5000"}, ...]
///
/// Also handles internal {date, ba} format from cached/derived data.
/// A chronological (date, value) series of chart points.
type DateSeries = Vec<(String, f64)>;

fn parse_chart_entries(entries: &serde_json::Value) -> DateSeries {
    let mut result = Vec::new();

    // Array format: [{key/date, value/ba}, ...]
    if let Some(entries_arr) = entries.as_array() {
        for item in entries_arr {
            let key = item
                .get("key")
                .or_else(|| item.get("date"))
                .and_then(|k| k.as_str());
            let value = item
                .get("value")
                .or_else(|| item.get("ba"))
                .and_then(|v| v.as_f64())
                .or_else(|| {
                    item.get("value")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<f64>().ok())
                });
            if let (Some(k), Some(v)) = (key, value) {
                result.push((k.to_string(), v));
            }
        }
    }
    // Object format: {"2026-01-01T...": "5000", ...}
    else if let Some(entries_obj) = entries.as_object() {
        for (key, value) in entries_obj {
            let v = value
                .as_f64()
                .or_else(|| value.as_str().and_then(|s| s.parse::<f64>().ok()));
            if let Some(v) = v {
                result.push((key.clone(), v));
            }
        }
    }

    result
}

/// Aggregate monthly chart data into quarterly buckets.
/// For balance data, takes the last value of each quarter (end-of-quarter balance).
/// Handles both object entries {"date": value} and array entries [{key, value}].
fn aggregate_monthly_to_quarterly(mut chart_line: ChartLine) -> ChartLine {
    for dataset in chart_line.iter_mut() {
        // Normalize entries to object format first
        if let Some(entries_arr) = dataset.entries.as_array() {
            let mut obj = serde_json::Map::new();
            for item in entries_arr {
                if let (Some(key), Some(value)) = (
                    item.get("key")
                        .or_else(|| item.get("date"))
                        .and_then(|k| k.as_str()),
                    item.get("value"),
                ) {
                    obj.insert(key.to_string(), value.clone());
                }
            }
            dataset.entries = serde_json::Value::Object(obj);
        }

        if let Some(entries_obj) = dataset.entries.as_object() {
            // Parse all entries into (date, quarter_key, value) tuples and sort by date
            let mut sorted: Vec<(chrono::NaiveDate, String, f64)> = entries_obj
                .iter()
                .filter_map(|(key, value)| {
                    let date_part = key.split('T').next()?;
                    let date = chrono::NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()?;
                    let quarter = ((date.month() - 1) / 3) + 1;
                    let q_key = format!("{}-Q{}", date.year(), quarter);
                    let v = value
                        .as_f64()
                        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))?;
                    Some((date, q_key, v))
                })
                .collect();
            sorted.sort_by_key(|(date, _, _)| *date);

            // Take the last value per quarter (end-of-quarter balance), preserving order
            let mut quarterly: std::collections::BTreeMap<String, f64> =
                std::collections::BTreeMap::new();
            for (_date, q_key, value) in sorted {
                quarterly.insert(q_key, value);
            }

            dataset.entries = serde_json::Value::Object(
                quarterly
                    .into_iter()
                    .filter_map(|(k, v)| {
                        serde_json::Number::from_f64(v).map(|n| (k, serde_json::Value::Number(n)))
                    })
                    .collect(),
            );
        }
    }
    chart_line
}

#[cfg(test)]
mod period_key_tests {
    use super::*;

    #[test]
    fn test_monthly_period_key_clamped_to_end_date() {
        // When end date is mid-month and a prior full month already exists,
        // the partial last month is skipped entirely to avoid showing two
        // points one day apart (e.g., Aug 31 + Sep 1 when end date is Sep 1).
        let keys = FireflyClient::generate_period_keys("2025-07-01", "2025-08-05", "1M").unwrap();

        // July: last day is July 31 — full month, included
        assert_eq!(keys[0], "2025-07-31T00:00:00+00:00");

        // August: partial month (only 5 days), skipped because July is already present.
        assert_eq!(keys.len(), 1);
    }

    #[test]
    fn test_monthly_period_key_full_months() {
        // When the range covers full months, keys should be last day of each month
        let keys = FireflyClient::generate_period_keys("2025-07-01", "2025-08-31", "1M").unwrap();

        assert_eq!(keys[0], "2025-07-31T00:00:00+00:00");
        assert_eq!(keys[1], "2025-08-31T00:00:00+00:00");
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn test_monthly_period_key_single_partial_month() {
        // Range within a single month
        let keys = FireflyClient::generate_period_keys("2025-08-10", "2025-08-20", "1M").unwrap();

        // Key should be clamped to end date (Aug 20), not Aug 31
        assert_eq!(keys[0], "2025-08-20T00:00:00+00:00");
        assert_eq!(keys.len(), 1);
    }

    #[test]
    fn test_daily_period_keys_no_clamping_needed() {
        // Daily keys are the current date itself, so no clamping issue
        let keys = FireflyClient::generate_period_keys("2025-08-01", "2025-08-05", "1D").unwrap();

        assert_eq!(keys.len(), 5);
        assert_eq!(keys[0], "2025-08-01T00:00:00+00:00");
        assert_eq!(keys[4], "2025-08-05T00:00:00+00:00");
    }

    #[test]
    fn test_weekly_period_keys_no_future() {
        // Weekly keys are Monday of each week — should not extend beyond end date
        let keys = FireflyClient::generate_period_keys("2025-08-04", "2025-08-12", "1W").unwrap();

        // Aug 4 is Monday, Aug 11 is Monday
        // Week of Aug 4: key is Aug 4 (Monday)
        // Week of Aug 11: key is Aug 11 (Monday) — within range
        assert_eq!(keys[0], "2025-08-04T00:00:00+00:00");
        assert_eq!(keys[1], "2025-08-11T00:00:00+00:00");
        assert_eq!(keys.len(), 2);
    }

    #[test]
    fn test_quarterly_period_keys() {
        let keys = FireflyClient::generate_period_keys("2025-01-01", "2025-07-15", "1Q").unwrap();

        // Q1 starts Jan 1, Q2 starts Apr 1 — both within range
        assert_eq!(keys[0], "2025-01-01T00:00:00+00:00");
        assert_eq!(keys[1], "2025-04-01T00:00:00+00:00");
        // Q3 starts Jul 1 — Jul 1 <= Jul 15, so included
        assert_eq!(keys[2], "2025-07-01T00:00:00+00:00");
        assert_eq!(keys.len(), 3);
    }

    #[test]
    fn test_get_period_key_clamped_to_end() {
        // Without end date, get_period_key returns last day of month (no clamping)
        let key = FireflyClient::get_period_key("2025-08-03T10:00:00+00:00", "1M", None);
        assert_eq!(key, "2025-08-31T00:00:00+00:00");

        // With end date, the key is clamped to the end date
        let key =
            FireflyClient::get_period_key("2025-08-03T10:00:00+00:00", "1M", Some("2025-08-05"));
        assert_eq!(key, "2025-08-05T00:00:00+00:00");

        // When end date is beyond last of month, no clamping needed
        let key =
            FireflyClient::get_period_key("2025-08-03T10:00:00+00:00", "1M", Some("2025-08-31"));
        assert_eq!(key, "2025-08-31T00:00:00+00:00");
    }
}
