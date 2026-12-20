use chrono::{DateTime, Utc};
use log::debug;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use crate::models::Exclusions;
use crate::storage::PersistentCache;

/// Cache entry with expiration time
#[derive(Debug, Clone)]
struct CacheEntry<T> {
    data: T,
    expires_at: DateTime<Utc>,
}

/// Marker for one in-flight transaction chunk download (R2): every caller
/// of the same chunk key shares this `OnceCell`, so exactly one of them
/// performs the download and the rest await its result. The cell stores
/// the whole `Result`, success or failure: a failure left the cell empty
/// (as in `get_or_try_init`), so a waiter reaching it after the download
/// failed would start a second download; storing the `Err` makes every
/// waiter of one cell receive exactly one result.
type InFlightTransactionChunk =
    Arc<tokio::sync::OnceCell<Result<Arc<Vec<serde_json::Value>>, String>>>;

/// Two-tier cache: in-memory HashMap backed by persistent SQLite storage.
/// - In-memory: fast, but lost on restart
/// - Persistent: survives restarts, slightly slower but still fast (SQLite)
///
/// Get flow: in-memory -> persistent (load into memory) -> miss
/// Set flow: in-memory + persistent
/// Clear flow: in-memory + persistent
pub struct DataCache {
    accounts: RwLock<HashMap<String, CacheEntry<String>>>,
    balance_history: RwLock<HashMap<String, CacheEntry<String>>>,
    budgets: RwLock<HashMap<String, CacheEntry<String>>>,
    budget_spent: RwLock<HashMap<String, CacheEntry<String>>>,
    budget_spent_history: RwLock<HashMap<String, CacheEntry<String>>>,
    earned_spent: RwLock<HashMap<String, CacheEntry<String>>>,
    expenses_by_category: RwLock<HashMap<String, CacheEntry<String>>>,
    net_worth: RwLock<HashMap<String, CacheEntry<String>>>,
    subcategory_spend: RwLock<HashMap<String, CacheEntry<String>>>,
    categories: RwLock<HashMap<String, CacheEntry<String>>>,
    budget_limit: RwLock<HashMap<String, CacheEntry<String>>>,
    budget_limits: RwLock<HashMap<String, CacheEntry<String>>>,
    card_paydown: RwLock<HashMap<String, CacheEntry<String>>>,
    saved_this_month: RwLock<HashMap<String, CacheEntry<String>>>,
    reimbursement_summary: RwLock<HashMap<String, CacheEntry<String>>>,
    label_spend: RwLock<HashMap<String, CacheEntry<String>>>,
    label_composition: RwLock<HashMap<String, CacheEntry<String>>>,
    budget_breakdown: RwLock<HashMap<String, CacheEntry<String>>>,
    label_unlabeled: RwLock<HashMap<String, CacheEntry<String>>>,
    label_transactions: RwLock<HashMap<String, CacheEntry<String>>>,
    subscription_list: RwLock<HashMap<String, CacheEntry<String>>>,
    subscription_groups: RwLock<HashMap<String, CacheEntry<String>>>,
    subscription_spend: RwLock<HashMap<String, CacheEntry<String>>>,
    month_summary: RwLock<HashMap<String, CacheEntry<String>>>,
    transaction_chunks: RwLock<HashMap<String, CacheEntry<Arc<Vec<serde_json::Value>>>>>,
    /// Memory-only map of chunk downloads in flight (R2.1): concurrent
    /// callers share one `OnceCell` per key, so only one downloads.
    in_flight_transaction_chunks: Mutex<HashMap<String, InFlightTransactionChunk>>,
    /// Generation of the chunk cache and in-flight state (issue #123).
    /// `clear_all` bumps it, so a download that started before the clear
    /// cannot write its result back into the cache after the clear.
    chunk_generation: AtomicU64,
    ttl_seconds: u64,
}

/// Cache version: increment to invalidate all existing cached entries.
/// Bumped to 2 to clear entries created with the broken date parser that
/// only accepted +00:00 timezone offsets.
/// Bumped to 5 to clear entries cached while liability accounts were
/// incorrectly filtered out of type=liability requests (Firefly III v6
/// reports them as "liabilities").
const CACHE_VERSION: &str = "5";

impl DataCache {
    pub fn new(ttl_seconds: u64) -> Self {
        Self {
            accounts: RwLock::new(HashMap::new()),
            balance_history: RwLock::new(HashMap::new()),
            budgets: RwLock::new(HashMap::new()),
            budget_spent: RwLock::new(HashMap::new()),
            budget_spent_history: RwLock::new(HashMap::new()),
            earned_spent: RwLock::new(HashMap::new()),
            expenses_by_category: RwLock::new(HashMap::new()),
            net_worth: RwLock::new(HashMap::new()),
            subcategory_spend: RwLock::new(HashMap::new()),
            categories: RwLock::new(HashMap::new()),
            budget_limit: RwLock::new(HashMap::new()),
            budget_limits: RwLock::new(HashMap::new()),
            card_paydown: RwLock::new(HashMap::new()),
            saved_this_month: RwLock::new(HashMap::new()),
            reimbursement_summary: RwLock::new(HashMap::new()),
            label_spend: RwLock::new(HashMap::new()),
            label_composition: RwLock::new(HashMap::new()),
            budget_breakdown: RwLock::new(HashMap::new()),
            label_unlabeled: RwLock::new(HashMap::new()),
            label_transactions: RwLock::new(HashMap::new()),
            subscription_list: RwLock::new(HashMap::new()),
            subscription_groups: RwLock::new(HashMap::new()),
            subscription_spend: RwLock::new(HashMap::new()),
            month_summary: RwLock::new(HashMap::new()),
            transaction_chunks: RwLock::new(HashMap::new()),
            in_flight_transaction_chunks: Mutex::new(HashMap::new()),
            chunk_generation: AtomicU64::new(0),
            ttl_seconds,
        }
    }

    fn is_expired<T>(entry: &CacheEntry<T>) -> bool {
        Utc::now() > entry.expires_at
    }

    fn make_entry(data: String, ttl_seconds: u64) -> CacheEntry<String> {
        let expires_at = Utc::now() + chrono::Duration::seconds(ttl_seconds as i64);
        CacheEntry { data, expires_at }
    }

    /// The TTL in effect: the `cache_ttl` saved on the /settings page
    /// overrides the value from startup. Resolved on every write so a
    /// settings change applies to the next cached entry without a restart.
    fn current_ttl(&self) -> u64 {
        crate::storage::Storage::get_settings_unchecked()
            .and_then(|s| s.cache_ttl)
            .filter(|t| *t > 0)
            .unwrap_or(self.ttl_seconds)
    }

    // ── Generic helpers ──────────────────────────────────────────────

    /// Try in-memory cache; on miss, try persistent cache and promote to memory.
    fn get_tiered(
        mem_cache: &RwLock<HashMap<String, CacheEntry<String>>>,
        persist_key: &str,
    ) -> Option<String> {
        // 1. In-memory check
        if let Ok(cache) = mem_cache.read() {
            if let Some(entry) = cache.get(persist_key) {
                if !Self::is_expired(entry) {
                    return Some(entry.data.clone());
                }
            }
        }

        // 2. Persistent cache check -> promote to memory
        if let Some(data) = PersistentCache::get(persist_key) {
            debug!("Persistent cache hit: {}", persist_key);
            if let Ok(mut cache) = mem_cache.write() {
                let entry = Self::make_entry(data.clone(), 3600); // 1h in-memory TTL on promote
                cache.insert(persist_key.to_string(), entry);
            }
            return Some(data);
        }

        None
    }

    /// Write to both in-memory and persistent cache.
    fn set_tiered(
        mem_cache: &RwLock<HashMap<String, CacheEntry<String>>>,
        persist_key: &str,
        data: &str,
        ttl_seconds: u64,
    ) {
        // In-memory
        if let Ok(mut cache) = mem_cache.write() {
            let entry = Self::make_entry(data.to_string(), ttl_seconds);
            cache.insert(persist_key.to_string(), entry);
        }
        // Persistent
        PersistentCache::set(persist_key, data, ttl_seconds);
    }

    /// Clear both tiers for a specific cache map and optional prefix.
    fn clear_tiered(
        mem_cache: &RwLock<HashMap<String, CacheEntry<String>>>,
        persist_prefix: Option<&str>,
    ) {
        if let Ok(mut cache) = mem_cache.write() {
            cache.clear();
        }
        if let Some(prefix) = persist_prefix {
            PersistentCache::clear_prefix(prefix);
        }
    }

    // ── Accounts ─────────────────────────────────────────────────────

    fn account_key(type_filter: Option<&str>) -> String {
        match type_filter {
            Some(t) => format!("v{}:accounts:{}", CACHE_VERSION, t),
            None => format!("v{}:accounts:all", CACHE_VERSION),
        }
    }

    pub fn get_accounts(&self, type_filter: Option<String>) -> Option<String> {
        let key = Self::account_key(type_filter.as_deref());
        Self::get_tiered(&self.accounts, &key)
    }

    pub fn set_accounts(&self, type_filter: Option<String>, data: String) {
        let key = Self::account_key(type_filter.as_deref());
        Self::set_tiered(&self.accounts, &key, &data, self.current_ttl());
    }

    // ── Balance history ──────────────────────────────────────────────

    fn balance_history_key(
        account_ids: Option<&[String]>,
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
    ) -> String {
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        format!(
            "v{}:balance:{}:{}:{}:{}",
            CACHE_VERSION, accounts, start, end, period
        )
    }

    pub fn get_balance_history(
        &self,
        account_ids: Option<Vec<String>>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
    ) -> Option<String> {
        let key = Self::balance_history_key(
            account_ids.as_deref(),
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
        );
        Self::get_tiered(&self.balance_history, &key)
    }

    pub fn set_balance_history(
        &self,
        account_ids: Option<Vec<String>>,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        data: String,
    ) {
        let key = Self::balance_history_key(
            account_ids.as_deref(),
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
        );
        Self::set_tiered(&self.balance_history, &key, &data, self.current_ttl());
    }

    // ── Budgets ──────────────────────────────────────────────────────

    fn budget_key(start_date: Option<&str>, end_date: Option<&str>) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        format!("v{}:budgets:{}:{}", CACHE_VERSION, start, end)
    }

    pub fn get_budgets(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Option<String> {
        let key = Self::budget_key(start_date.as_deref(), end_date.as_deref());
        Self::get_tiered(&self.budgets, &key)
    }

    pub fn set_budgets(&self, start_date: Option<String>, end_date: Option<String>, data: String) {
        let key = Self::budget_key(start_date.as_deref(), end_date.as_deref());
        Self::set_tiered(&self.budgets, &key, &data, self.current_ttl());
    }

    // ── Budget spent ─────────────────────────────────────────────────

    fn budget_spent_key(
        start_date: Option<&str>,
        end_date: Option<&str>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        format!(
            "v{}:budget_spent:{}:{}:{}",
            CACHE_VERSION,
            start,
            end,
            exclusions.cache_key()
        )
    }

    pub fn get_budget_spent(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::budget_spent_key(start_date.as_deref(), end_date.as_deref(), exclusions);
        Self::get_tiered(&self.budget_spent, &key)
    }

    pub fn set_budget_spent(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::budget_spent_key(start_date.as_deref(), end_date.as_deref(), exclusions);
        Self::set_tiered(&self.budget_spent, &key, &data, self.current_ttl());
    }

    // ── Budget spent history (time-series) ──────────────────────────

    fn budget_spent_history_key(
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:budget_spent_hist:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            start,
            end,
            period,
            accounts,
            exclusions.cache_key()
        )
    }

    pub fn get_budget_spent_history(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::budget_spent_history_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            exclusions,
        );
        Self::get_tiered(&self.budget_spent_history, &key)
    }

    pub fn set_budget_spent_history(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::budget_spent_history_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            exclusions,
        );
        Self::set_tiered(&self.budget_spent_history, &key, &data, self.current_ttl());
    }

    // ── Earned / Spent ───────────────────────────────────────────────

    fn excluded_accounts_key(excluded_account_ids: Option<&[String]>) -> String {
        match excluded_account_ids {
            Some(ids) if !ids.is_empty() => {
                let mut sorted: Vec<&str> = ids.iter().map(String::as_str).collect();
                sorted.sort();
                sorted.dedup();
                sorted.join(",")
            }
            _ => String::new(),
        }
    }

    fn earned_spent_key(
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        excluded_account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:earned_spent:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            start,
            end,
            period,
            accounts,
            Self::excluded_accounts_key(excluded_account_ids),
            exclusions.cache_key()
        )
    }

    pub fn get_earned_spent(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        excluded_account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::earned_spent_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            excluded_account_ids.as_deref(),
            exclusions,
        );
        Self::get_tiered(&self.earned_spent, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_earned_spent(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        excluded_account_ids: Option<Vec<String>>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::earned_spent_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            excluded_account_ids.as_deref(),
            exclusions,
        );
        Self::set_tiered(&self.earned_spent, &key, &data, self.current_ttl());
    }

    // ── Saved this month ───────────────────────────────────────────────

    fn saved_this_month_key(
        month: &str,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let accounts = match account_ids {
            Some(ids) if !ids.is_empty() => ids.join(","),
            _ => "all".to_string(),
        };
        format!(
            "v{}:saved_this_month:{}:{}:{}",
            CACHE_VERSION,
            month,
            accounts,
            exclusions.cache_key()
        )
    }

    pub fn get_saved_this_month(
        &self,
        month: &str,
        account_ids: Option<&Vec<String>>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::saved_this_month_key(month, account_ids.map(|v| v.as_slice()), exclusions);
        Self::get_tiered(&self.saved_this_month, &key)
    }

    pub fn set_saved_this_month(
        &self,
        month: &str,
        account_ids: Option<&Vec<String>>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::saved_this_month_key(month, account_ids.map(|v| v.as_slice()), exclusions);
        Self::set_tiered(&self.saved_this_month, &key, &data, self.current_ttl());
    }

    // ── Reimbursement summary ──────────────────────────────────────────

    fn reimbursement_summary_key(
        start: &str,
        end: &str,
        expense_markers: &Exclusions,
        reimbursement_markers: &Exclusions,
    ) -> String {
        // `e=` / `r=` prefixes keep expense markers and reimbursement
        // markers distinct in the key (both use `c=`/`b=` internally).
        format!(
            "v{}:reimb:{}:{}:e={}:r={}",
            CACHE_VERSION,
            start,
            end,
            expense_markers.cache_key(),
            reimbursement_markers.cache_key()
        )
    }

    pub fn get_reimbursement_summary(
        &self,
        start: &str,
        end: &str,
        expense_markers: &Exclusions,
        reimbursement_markers: &Exclusions,
    ) -> Option<String> {
        let key =
            Self::reimbursement_summary_key(start, end, expense_markers, reimbursement_markers);
        Self::get_tiered(&self.reimbursement_summary, &key)
    }

    pub fn set_reimbursement_summary(
        &self,
        start: &str,
        end: &str,
        expense_markers: &Exclusions,
        reimbursement_markers: &Exclusions,
        data: String,
    ) {
        let key =
            Self::reimbursement_summary_key(start, end, expense_markers, reimbursement_markers);
        Self::set_tiered(&self.reimbursement_summary, &key, &data, self.current_ttl());
    }

    // ── Expenses by category ─────────────────────────────────────────

    fn expenses_category_key(
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        graph_mode: Option<&str>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        let mode = graph_mode.unwrap_or("subcategory");
        format!(
            "v{}:expenses_cat:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            start,
            end,
            period,
            accounts,
            mode,
            exclusions.cache_key()
        )
    }

    pub fn get_expenses_by_category(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        graph_mode: Option<String>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::expenses_category_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            graph_mode.as_deref(),
            exclusions,
        );
        Self::get_tiered(&self.expenses_by_category, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_expenses_by_category(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        graph_mode: Option<String>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::expenses_category_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            graph_mode.as_deref(),
            exclusions,
        );
        Self::set_tiered(&self.expenses_by_category, &key, &data, self.current_ttl());
    }

    // ── Net worth ────────────────────────────────────────────────────

    fn net_worth_key(
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        format!("v{}:net_worth:{}:{}:{}", CACHE_VERSION, start, end, period)
    }

    pub fn get_net_worth(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
    ) -> Option<String> {
        let key = Self::net_worth_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
        );
        Self::get_tiered(&self.net_worth, &key)
    }

    pub fn set_net_worth(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        data: String,
    ) {
        let key = Self::net_worth_key(
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
        );
        Self::set_tiered(&self.net_worth, &key, &data, self.current_ttl());
    }

    // ── Subcategory spend ────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn subcategory_spend_key(
        parent_categories: &[String],
        subcategories: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        graph_mode: Option<&str>,
        exclusions: &Exclusions,
    ) -> String {
        let parents = parent_categories.join(",");
        let subcats = subcategories.join(",");
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        let mode = graph_mode.unwrap_or("subcategory");
        format!(
            "v{}:subcat_spend:{}:{}:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            parents,
            subcats,
            start,
            end,
            period,
            accounts,
            mode,
            exclusions.cache_key()
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_subcategory_spend(
        &self,
        parent_categories: &[String],
        subcategories: &[String],
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        graph_mode: Option<String>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::subcategory_spend_key(
            parent_categories,
            subcategories,
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            graph_mode.as_deref(),
            exclusions,
        );
        Self::get_tiered(&self.subcategory_spend, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_subcategory_spend(
        &self,
        parent_categories: &[String],
        subcategories: &[String],
        start_date: Option<String>,
        end_date: Option<String>,
        period: Option<String>,
        account_ids: Option<Vec<String>>,
        graph_mode: Option<String>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::subcategory_spend_key(
            parent_categories,
            subcategories,
            start_date.as_deref(),
            end_date.as_deref(),
            period.as_deref(),
            account_ids.as_deref(),
            graph_mode.as_deref(),
            exclusions,
        );
        Self::set_tiered(&self.subcategory_spend, &key, &data, self.current_ttl());
    }

    // ── Categories ───────────────────────────────────────────────────

    fn categories_key() -> String {
        format!("v{}:categories", CACHE_VERSION)
    }

    pub fn get_categories(&self) -> Option<String> {
        let key = Self::categories_key();
        Self::get_tiered(&self.categories, &key)
    }

    pub fn set_categories(&self, data: String) {
        let key = Self::categories_key();
        Self::set_tiered(&self.categories, &key, &data, self.current_ttl());
    }

    // ── Subscriptions ────────────────────────────────────────────────

    fn subscription_list_key() -> String {
        format!("v{}:subscriptions", CACHE_VERSION)
    }

    pub fn get_subscription_list(&self) -> Option<String> {
        let key = Self::subscription_list_key();
        Self::get_tiered(&self.subscription_list, &key)
    }

    pub fn set_subscription_list(&self, data: String) {
        let key = Self::subscription_list_key();
        Self::set_tiered(&self.subscription_list, &key, &data, self.current_ttl());
    }

    fn subscription_groups_key() -> String {
        format!("v{}:subscription_groups", CACHE_VERSION)
    }

    pub fn get_subscription_groups(&self) -> Option<String> {
        let key = Self::subscription_groups_key();
        Self::get_tiered(&self.subscription_groups, &key)
    }

    pub fn set_subscription_groups(&self, data: String) {
        let key = Self::subscription_groups_key();
        Self::set_tiered(&self.subscription_groups, &key, &data, self.current_ttl());
    }

    #[allow(clippy::too_many_arguments)]
    fn subscription_spend_key(
        subscription_ids: &[String],
        group_ids: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        split_groups: bool,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let subs = subscription_ids.join(",");
        let groups = group_ids.join(",");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        let split = if split_groups { "split" } else { "grouped" };
        format!(
            "v{}:subscription_spend:{}:{}:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            subs,
            groups,
            start,
            end,
            period,
            accounts,
            exclusions.cache_key(),
            split
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_subscription_spend(
        &self,
        subscription_ids: &[String],
        group_ids: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        split_groups: bool,
    ) -> Option<String> {
        let key = Self::subscription_spend_key(
            subscription_ids,
            group_ids,
            start_date,
            end_date,
            period,
            account_ids,
            exclusions,
            split_groups,
        );
        Self::get_tiered(&self.subscription_spend, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_subscription_spend(
        &self,
        subscription_ids: &[String],
        group_ids: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        split_groups: bool,
        data: String,
    ) {
        let key = Self::subscription_spend_key(
            subscription_ids,
            group_ids,
            start_date,
            end_date,
            period,
            account_ids,
            exclusions,
            split_groups,
        );
        Self::set_tiered(&self.subscription_spend, &key, &data, self.current_ttl());
    }

    // ── Budget breakdown ─────────────────────────────────────────────

    fn budget_breakdown_key(
        budget_names: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        by: &str,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let budgets = budget_names.join(",");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:budget_breakdown:{}:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            budgets,
            start,
            end,
            period,
            by,
            accounts,
            exclusions.cache_key()
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_budget_breakdown(
        &self,
        budget_names: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        by: &str,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::budget_breakdown_key(
            budget_names,
            start_date,
            end_date,
            period,
            by,
            account_ids,
            exclusions,
        );
        Self::get_tiered(&self.budget_breakdown, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_budget_breakdown(
        &self,
        budget_names: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        by: &str,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::budget_breakdown_key(
            budget_names,
            start_date,
            end_date,
            period,
            by,
            account_ids,
            exclusions,
        );
        Self::set_tiered(&self.budget_breakdown, &key, &data, self.current_ttl());
    }

    // ── Monthly summary ──────────────────────────────────────────────

    /// `end` is the effective end of the month (today for the current
    /// month), so a cached current-month summary rolls over at midnight.
    fn month_summary_key(
        year: i32,
        month: u32,
        end: &str,
        account_ids: Option<&[String]>,
        excluded_account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let ids = |v: Option<&[String]>| v.map(|ids| ids.join(",")).unwrap_or_default();
        format!(
            "v{}:month_summary:{}-{:02}:{}:{}:{}:{}",
            CACHE_VERSION,
            year,
            month,
            end,
            ids(account_ids),
            ids(excluded_account_ids),
            exclusions.cache_key()
        )
    }

    pub fn get_month_summary(
        &self,
        year: i32,
        month: u32,
        end: &str,
        account_ids: Option<&[String]>,
        excluded_account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::month_summary_key(
            year,
            month,
            end,
            account_ids,
            excluded_account_ids,
            exclusions,
        );
        Self::get_tiered(&self.month_summary, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_month_summary(
        &self,
        year: i32,
        month: u32,
        end: &str,
        account_ids: Option<&[String]>,
        excluded_account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::month_summary_key(
            year,
            month,
            end,
            account_ids,
            excluded_account_ids,
            exclusions,
        );
        Self::set_tiered(&self.month_summary, &key, &data, self.current_ttl());
    }

    pub fn clear_month_summary(&self) {
        Self::clear_tiered(
            &self.month_summary,
            Some(&format!("v{}:month_summary:", CACHE_VERSION)),
        );
    }

    // ── Clear operations ─────────────────────────────────────────────

    // ── Label reports ────────────────────────────────────────────────

    #[allow(clippy::too_many_arguments)]
    fn label_spend_key(
        labels_json: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        include_unlabeled: bool,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let period = period.unwrap_or("default");
        let budgets = budget_names.join(",");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:label_spend:{}:{}:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            labels_json,
            start,
            end,
            period,
            budgets,
            accounts,
            include_unlabeled,
            exclusions.cache_key()
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_label_spend(
        &self,
        labels_json: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        include_unlabeled: bool,
    ) -> Option<String> {
        let key = Self::label_spend_key(
            labels_json,
            start_date,
            end_date,
            period,
            budget_names,
            account_ids,
            exclusions,
            include_unlabeled,
        );
        Self::get_tiered(&self.label_spend, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_label_spend(
        &self,
        labels_json: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        include_unlabeled: bool,
        data: String,
    ) {
        let key = Self::label_spend_key(
            labels_json,
            start_date,
            end_date,
            period,
            budget_names,
            account_ids,
            exclusions,
            include_unlabeled,
        );
        Self::set_tiered(&self.label_spend, &key, &data, self.current_ttl());
    }

    #[allow(clippy::too_many_arguments)]
    fn label_composition_key(
        labels_json: &str,
        budget: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:label_comp:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            labels_json,
            budget,
            start,
            end,
            accounts,
            exclusions.cache_key()
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_label_composition(
        &self,
        labels_json: &str,
        budget: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::label_composition_key(
            labels_json,
            budget,
            start_date,
            end_date,
            account_ids,
            exclusions,
        );
        Self::get_tiered(&self.label_composition, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_label_composition(
        &self,
        labels_json: &str,
        budget: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::label_composition_key(
            labels_json,
            budget,
            start_date,
            end_date,
            account_ids,
            exclusions,
        );
        Self::set_tiered(&self.label_composition, &key, &data, self.current_ttl());
    }

    fn label_unlabeled_key(
        labels_json: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let budgets = budget_names.join(",");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:label_unlabeled:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            labels_json,
            start,
            end,
            budgets,
            accounts,
            exclusions.cache_key()
        )
    }

    pub fn get_label_unlabeled(
        &self,
        labels_json: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::label_unlabeled_key(
            labels_json,
            start_date,
            end_date,
            budget_names,
            account_ids,
            exclusions,
        );
        Self::get_tiered(&self.label_unlabeled, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_label_unlabeled(
        &self,
        labels_json: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::label_unlabeled_key(
            labels_json,
            start_date,
            end_date,
            budget_names,
            account_ids,
            exclusions,
        );
        Self::set_tiered(&self.label_unlabeled, &key, &data, self.current_ttl());
    }

    #[allow(clippy::too_many_arguments)]
    fn label_transactions_key(
        labels_json: &str,
        label_id: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        include_unbudgeted: bool,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let budgets = budget_names.join(",");
        let accounts = match account_ids {
            Some(ids) => ids.join(","),
            None => "all".to_string(),
        };
        format!(
            "v{}:label_tx:{}:{}:{}:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            labels_json,
            label_id,
            start,
            end,
            budgets,
            accounts,
            include_unbudgeted,
            exclusions.cache_key()
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn get_label_transactions(
        &self,
        labels_json: &str,
        label_id: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        include_unbudgeted: bool,
    ) -> Option<String> {
        let key = Self::label_transactions_key(
            labels_json,
            label_id,
            start_date,
            end_date,
            budget_names,
            account_ids,
            exclusions,
            include_unbudgeted,
        );
        Self::get_tiered(&self.label_transactions, &key)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_label_transactions(
        &self,
        labels_json: &str,
        label_id: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        budget_names: &[String],
        account_ids: Option<&[String]>,
        exclusions: &Exclusions,
        include_unbudgeted: bool,
        data: String,
    ) {
        let key = Self::label_transactions_key(
            labels_json,
            label_id,
            start_date,
            end_date,
            budget_names,
            account_ids,
            exclusions,
            include_unbudgeted,
        );
        Self::set_tiered(&self.label_transactions, &key, &data, self.current_ttl());
    }

    pub fn clear_label_spend(&self) {
        Self::clear_tiered(
            &self.label_spend,
            Some(&format!("v{}:label_spend:", CACHE_VERSION)),
        );
    }

    pub fn clear_label_composition(&self) {
        Self::clear_tiered(
            &self.label_composition,
            Some(&format!("v{}:label_comp:", CACHE_VERSION)),
        );
    }

    pub fn clear_label_unlabeled(&self) {
        Self::clear_tiered(
            &self.label_unlabeled,
            Some(&format!("v{}:label_unlabeled:", CACHE_VERSION)),
        );
    }

    pub fn clear_label_transactions(&self) {
        Self::clear_tiered(
            &self.label_transactions,
            Some(&format!("v{}:label_tx:", CACHE_VERSION)),
        );
    }

    pub fn clear_all(&self) {
        self.clear_accounts();
        self.clear_balance_history();
        self.clear_budgets();
        self.clear_budget_spent();
        self.clear_budget_spent_history();
        self.clear_earned_spent();
        self.clear_expenses_by_category();
        self.clear_net_worth();
        self.clear_subcategory_spend();
        self.clear_categories();
        self.clear_budget_limit();
        self.clear_budget_limits();
        self.clear_card_paydown();
        self.clear_saved_this_month();
        self.clear_reimbursement_summary();
        self.clear_label_spend();
        self.clear_label_composition();
        self.clear_label_unlabeled();
        self.clear_label_transactions();
        self.clear_subscription_list();
        self.clear_subscription_groups();
        self.clear_subscription_spend();
        self.clear_budget_breakdown();
        self.clear_month_summary();
        self.clear_transaction_chunks();

        // Issue #123: a cache clear also drops chunk downloads in flight.
        // Bump the generation and clear the in-flight map under the same
        // lock, then clear the chunk cache again: a download that passed
        // its generation check just before the bump cannot write a stale
        // entry back after the clear.
        if let Ok(mut map) = self.in_flight_transaction_chunks.lock() {
            self.chunk_generation.fetch_add(1, Ordering::SeqCst);
            map.clear();
        }
        self.clear_transaction_chunks();
    }

    pub fn clear_budget_breakdown(&self) {
        Self::clear_tiered(
            &self.budget_breakdown,
            Some(&format!("v{}:budget_breakdown:", CACHE_VERSION)),
        );
    }

    pub fn clear_accounts(&self) {
        Self::clear_tiered(
            &self.accounts,
            Some(&format!("v{}:accounts:", CACHE_VERSION)),
        );
    }

    pub fn clear_balance_history(&self) {
        Self::clear_tiered(
            &self.balance_history,
            Some(&format!("v{}:balance:", CACHE_VERSION)),
        );
    }

    pub fn clear_budgets(&self) {
        Self::clear_tiered(&self.budgets, Some(&format!("v{}:budgets:", CACHE_VERSION)));
    }

    pub fn clear_budget_spent(&self) {
        Self::clear_tiered(
            &self.budget_spent,
            Some(&format!("v{}:budget_spent:", CACHE_VERSION)),
        );
    }

    pub fn clear_budget_spent_history(&self) {
        Self::clear_tiered(
            &self.budget_spent_history,
            Some(&format!("v{}:budget_spent_hist:", CACHE_VERSION)),
        );
    }

    pub fn clear_earned_spent(&self) {
        Self::clear_tiered(
            &self.earned_spent,
            Some(&format!("v{}:earned_spent:", CACHE_VERSION)),
        );
    }

    pub fn clear_saved_this_month(&self) {
        Self::clear_tiered(
            &self.saved_this_month,
            Some(&format!("v{}:saved_this_month:", CACHE_VERSION)),
        );
    }

    pub fn clear_reimbursement_summary(&self) {
        Self::clear_tiered(
            &self.reimbursement_summary,
            Some(&format!("v{}:reimb:", CACHE_VERSION)),
        );
    }

    pub fn clear_expenses_by_category(&self) {
        Self::clear_tiered(
            &self.expenses_by_category,
            Some(&format!("v{}:expenses_cat:", CACHE_VERSION)),
        );
    }

    pub fn clear_net_worth(&self) {
        Self::clear_tiered(
            &self.net_worth,
            Some(&format!("v{}:net_worth:", CACHE_VERSION)),
        );
    }

    pub fn clear_subcategory_spend(&self) {
        Self::clear_tiered(
            &self.subcategory_spend,
            Some(&format!("v{}:subcat_spend:", CACHE_VERSION)),
        );
    }

    pub fn clear_categories(&self) {
        Self::clear_tiered(
            &self.categories,
            Some(&format!("v{}:categories", CACHE_VERSION)),
        );
    }

    pub fn clear_subscription_list(&self) {
        Self::clear_tiered(
            &self.subscription_list,
            Some(&format!("v{}:subscriptions", CACHE_VERSION)),
        );
    }

    pub fn clear_subscription_groups(&self) {
        Self::clear_tiered(
            &self.subscription_groups,
            Some(&format!("v{}:subscription_groups", CACHE_VERSION)),
        );
    }

    pub fn clear_subscription_spend(&self) {
        Self::clear_tiered(
            &self.subscription_spend,
            Some(&format!("v{}:subscription_spend:", CACHE_VERSION)),
        );
    }

    // ── Budget limit ───────────────────────────────────────────────────

    fn budget_limit_key(
        budget_id: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        format!(
            "v{}:budget_limit:{}:{}:{}",
            CACHE_VERSION, budget_id, start, end
        )
    }

    pub fn get_budget_limit(
        &self,
        budget_id: &str,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Option<String> {
        let key = Self::budget_limit_key(budget_id, start_date.as_deref(), end_date.as_deref());
        Self::get_tiered(&self.budget_limit, &key)
    }

    pub fn set_budget_limit(
        &self,
        budget_id: &str,
        start_date: Option<String>,
        end_date: Option<String>,
        data: String,
    ) {
        let key = Self::budget_limit_key(budget_id, start_date.as_deref(), end_date.as_deref());
        Self::set_tiered(&self.budget_limit, &key, &data, self.current_ttl());
    }

    pub fn clear_budget_limit(&self) {
        Self::clear_tiered(
            &self.budget_limit,
            Some(&format!("v{}:budget_limit:", CACHE_VERSION)),
        );
    }

    // ── Bulk budget limits (/v1/budget-limits) ───────────────────────

    fn budget_limits_key(start_date: Option<&str>, end_date: Option<&str>) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        format!("v{}:budget_limits:{}:{}", CACHE_VERSION, start, end)
    }

    pub fn get_budget_limits(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Option<String> {
        let key = Self::budget_limits_key(start_date.as_deref(), end_date.as_deref());
        Self::get_tiered(&self.budget_limits, &key)
    }

    pub fn set_budget_limits(
        &self,
        start_date: Option<String>,
        end_date: Option<String>,
        data: String,
    ) {
        let key = Self::budget_limits_key(start_date.as_deref(), end_date.as_deref());
        Self::set_tiered(&self.budget_limits, &key, &data, self.current_ttl());
    }

    pub fn clear_budget_limits(&self) {
        Self::clear_tiered(
            &self.budget_limits,
            Some(&format!("v{}:budget_limits:", CACHE_VERSION)),
        );
    }

    // ── Card paydown ─────────────────────────────────────────────────

    fn card_paydown_key(
        account_ids: &[String],
        start_date: Option<&str>,
        end_date: Option<&str>,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let accounts = if account_ids.is_empty() {
            "all".to_string()
        } else {
            account_ids.join(",")
        };
        format!(
            "v{}:card_paydown:{}:{}:{}",
            CACHE_VERSION, accounts, start, end
        )
    }

    pub fn get_card_paydown(
        &self,
        account_ids: &[String],
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Option<String> {
        let key = Self::card_paydown_key(account_ids, start_date.as_deref(), end_date.as_deref());
        Self::get_tiered(&self.card_paydown, &key)
    }

    pub fn set_card_paydown(
        &self,
        account_ids: &[String],
        start_date: Option<String>,
        end_date: Option<String>,
        data: String,
    ) {
        let key = Self::card_paydown_key(account_ids, start_date.as_deref(), end_date.as_deref());
        Self::set_tiered(&self.card_paydown, &key, &data, self.current_ttl());
    }

    pub fn clear_card_paydown(&self) {
        Self::clear_tiered(
            &self.card_paydown,
            Some(&format!("v{}:card_paydown:", CACHE_VERSION)),
        );
    }

    // ── Sankey flow ──────────────────────────────────────────────────

    fn sankey_flow_key(
        account_ids: &[String],
        flow_type: &str,
        start_date: Option<&str>,
        end_date: Option<&str>,
        exclusions: &Exclusions,
    ) -> String {
        let start = start_date.unwrap_or("default");
        let end = end_date.unwrap_or("default");
        let accounts = if account_ids.is_empty() {
            "all".to_string()
        } else {
            account_ids.join(",")
        };
        format!(
            "v{}:sankey:{}:{}:{}:{}:{}",
            CACHE_VERSION,
            accounts,
            flow_type,
            start,
            end,
            exclusions.cache_key()
        )
    }

    pub fn get_sankey_flow(
        &self,
        account_ids: &[String],
        flow_type: &crate::models::SankeyFlowType,
        start_date: Option<&str>,
        end_date: Option<&str>,
        exclusions: &Exclusions,
    ) -> Option<String> {
        let key = Self::sankey_flow_key(
            account_ids,
            &serde_json::to_string(flow_type).unwrap_or_default(),
            start_date,
            end_date,
            exclusions,
        );
        Self::get_tiered(&self.accounts, &key)
    }

    pub fn set_sankey_flow(
        &self,
        account_ids: &[String],
        flow_type: &crate::models::SankeyFlowType,
        start_date: String,
        end_date: String,
        exclusions: &Exclusions,
        data: String,
    ) {
        let key = Self::sankey_flow_key(
            account_ids,
            &serde_json::to_string(flow_type).unwrap_or_default(),
            Some(&start_date),
            Some(&end_date),
            exclusions,
        );
        Self::set_tiered(&self.accounts, &key, &data, self.current_ttl());
    }

    // ── Transaction chunk cache (raw transactions) ──────────────────

    fn transaction_chunk_key(start: &str, end: &str, type_filter: Option<&str>) -> String {
        format!("{}|{}|{}", start, end, type_filter.unwrap_or("-"))
    }

    pub fn get_transaction_chunk(
        &self,
        start: &str,
        end: &str,
        type_filter: Option<&str>,
    ) -> Option<Arc<Vec<serde_json::Value>>> {
        let key = Self::transaction_chunk_key(start, end, type_filter);
        if let Ok(cache) = self.transaction_chunks.read() {
            if let Some(entry) = cache.get(&key) {
                if !Self::is_expired(entry) {
                    return Some(entry.data.clone());
                }
            }
        }
        None
    }

    pub fn set_transaction_chunk(
        &self,
        start: &str,
        end: &str,
        type_filter: Option<&str>,
        data: Arc<Vec<serde_json::Value>>,
    ) {
        let key = Self::transaction_chunk_key(start, end, type_filter);
        let expires_at = Utc::now() + chrono::Duration::seconds(self.current_ttl() as i64);
        if let Ok(mut cache) = self.transaction_chunks.write() {
            // R1.5: drop expired entries so the cache does not grow without limit.
            cache.retain(|_, entry| !Self::is_expired(entry));
            cache.insert(key, CacheEntry { data, expires_at });
        }
    }

    pub fn clear_transaction_chunks(&self) {
        if let Ok(mut cache) = self.transaction_chunks.write() {
            cache.clear();
        }
    }

    /// Store a downloaded chunk only while the cache is still on the
    /// generation the download started on (issue #123): a `clear_all`
    /// bumps the generation, so a download spanning the clear drops its
    /// result instead of writing stale data back. `expires_at` is
    /// computed before locking, as in `set_transaction_chunk`.
    pub(crate) fn set_transaction_chunk_if_generation(
        &self,
        generation: u64,
        start: &str,
        end: &str,
        type_filter: Option<&str>,
        data: Arc<Vec<serde_json::Value>>,
    ) {
        let key = Self::transaction_chunk_key(start, end, type_filter);
        let expires_at = Utc::now() + chrono::Duration::seconds(self.current_ttl() as i64);
        if let Ok(mut cache) = self.transaction_chunks.write() {
            if self.chunk_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            // R1.5: drop expired entries so the cache does not grow without limit.
            cache.retain(|_, entry| !Self::is_expired(entry));
            cache.insert(key, CacheEntry { data, expires_at });
        }
    }

    // ── In-flight transaction chunk downloads (R2) ──────────────────

    /// Get-or-insert the marker for a chunk download that is in flight.
    /// Every caller with the same (start, end, type filter) gets the same
    /// `Arc`, so one of them downloads and the rest wait on the shared
    /// `OnceCell`. The current chunk-cache generation is returned with the
    /// cell: both are read under the same lock, so a caller never pairs a
    /// pre-clear cell with a post-clear generation (issue #123). Memory
    /// only: nothing here touches the SQLite `chart_cache` table.
    pub fn in_flight_transaction_chunk(
        &self,
        start: &str,
        end: &str,
        type_filter: Option<&str>,
    ) -> (InFlightTransactionChunk, u64) {
        let key = Self::transaction_chunk_key(start, end, type_filter);
        let mut map = self.in_flight_transaction_chunks.lock().unwrap();
        let generation = self.chunk_generation.load(Ordering::SeqCst);
        let cell = map
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::OnceCell::new()))
            .clone();
        (cell, generation)
    }

    /// Drop a chunk's in-flight marker once its download has ended,
    /// whether it worked or not. The entry is removed only while the map
    /// still holds the caller's own cell (`Arc::ptr_eq`): a marker
    /// replaced by a newer download for the same key is left alone
    /// (issue #123). Idempotent: removing with a stale cell, or for a key
    /// that is not in the map, is a no-op, and a later download starts
    /// from a fresh `OnceCell`.
    pub fn remove_in_flight_transaction_chunk(
        &self,
        start: &str,
        end: &str,
        type_filter: Option<&str>,
        in_flight: &InFlightTransactionChunk,
    ) {
        let key = Self::transaction_chunk_key(start, end, type_filter);
        if let Ok(mut map) = self.in_flight_transaction_chunks.lock() {
            let stored_is_callers = match map.get(&key) {
                Some(stored) => Arc::ptr_eq(stored, in_flight),
                None => false,
            };
            if stored_is_callers {
                map.remove(&key);
            }
        }
    }

    /// Test-only accessor for the number of in-flight chunk downloads.
    #[doc(hidden)]
    pub fn transaction_in_flight_count_for_test(&self) -> usize {
        self.in_flight_transaction_chunks
            .lock()
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// Test-only accessor for the number of cached transaction chunks.
    #[doc(hidden)]
    pub fn transaction_chunk_count_for_test(&self) -> usize {
        self.transaction_chunks.read().map(|c| c.len()).unwrap_or(0)
    }

    /// Test-only accessor for the earned/spent cache key.
    #[doc(hidden)]
    pub fn earned_spent_key_for_test(
        start_date: Option<&str>,
        end_date: Option<&str>,
        period: Option<&str>,
        account_ids: Option<&[String]>,
        excluded_account_ids: Option<&[String]>,
        exclusions: &Exclusions,
    ) -> String {
        Self::earned_spent_key(
            start_date,
            end_date,
            period,
            account_ids,
            excluded_account_ids,
            exclusions,
        )
    }

    pub fn clear_sankey_flow(&self) {
        Self::clear_tiered(&self.accounts, Some(&format!("v{}:sankey:", CACHE_VERSION)));
    }
}

impl Default for DataCache {
    fn default() -> Self {
        // Default TTL of 1 hour (3600s) — chart data doesn't change that often
        Self::new(3600)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, Once};

    static INIT: Once = Once::new();
    static TEST_MUTEX: Mutex<()> = Mutex::new(());

    fn init_test_data_dir() {
        INIT.call_once(|| {
            let test_dir = std::env::temp_dir().join("oxidize_test");
            // Clean up any stale data from previous runs
            let _ = std::fs::remove_dir_all(&test_dir);
            let _ = std::fs::create_dir_all(&test_dir);
            crate::storage::init_data_dir(test_dir.to_string_lossy().to_string());
        });
    }

    #[test]
    fn test_account_cache() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);
        let accounts = r#"["account1", "account2"]"#.to_string();

        cache.set_accounts(Some("asset".to_string()), accounts.clone());

        let cached = cache.get_accounts(Some("asset".to_string()));
        assert_eq!(cached, Some(accounts));
    }

    #[test]
    fn test_balance_history_cache() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);
        let data = r#"{"key": "value"}"#.to_string();

        cache.set_balance_history(
            Some(vec!["1".to_string()]),
            Some("2024-01-01".to_string()),
            Some("2024-01-31".to_string()),
            Some("1D".to_string()),
            data.clone(),
        );

        let cached = cache.get_balance_history(
            Some(vec!["1".to_string()]),
            Some("2024-01-01".to_string()),
            Some("2024-01-31".to_string()),
            Some("1D".to_string()),
        );
        assert_eq!(cached, Some(data));
    }

    #[test]
    fn test_cache_clear() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        // Clear persistent cache first to ensure isolation
        crate::storage::PersistentCache::clear_all();
        let cache = DataCache::new(300);
        cache.set_accounts(Some("asset".to_string()), r#"["a"]"#.to_string());

        cache.clear_all();

        let cached = cache.get_accounts(Some("asset".to_string()));
        assert_eq!(cached, None);
    }

    #[test]
    fn test_transaction_chunk_cache_round_trip() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);
        let data: Arc<Vec<serde_json::Value>> = Arc::new(vec![
            serde_json::json!({"id": "1"}),
            serde_json::json!({"id": "2"}),
        ]);

        cache.set_transaction_chunk("2024-01-01", "2024-01-31", None, data.clone());

        let cached = cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", None)
            .expect("chunk should be cached");
        assert_eq!(cached, data);

        // The type filter is part of the key: the same dates with a filter miss.
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", Some("withdrawals"))
            .is_none());

        // A filtered chunk is stored separately and does not evict the
        // unfiltered one.
        cache.set_transaction_chunk(
            "2024-01-01",
            "2024-01-31",
            Some("withdrawals"),
            data.clone(),
        );
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", Some("withdrawals"))
            .is_some());
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", None)
            .is_some());
        assert_eq!(cache.transaction_chunk_count_for_test(), 2);
    }

    #[test]
    fn test_transaction_chunk_cache_expired_removed() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        // Save default settings so no persisted cache_ttl overrides the
        // TTL-0 constructor and the chunks expire immediately.
        crate::storage::Storage::save_settings(&crate::models::Settings::default())
            .expect("save default settings");

        let cache = DataCache::new(0);
        let first: Arc<Vec<serde_json::Value>> = Arc::new(vec![serde_json::json!({"id": "a"})]);
        let second: Arc<Vec<serde_json::Value>> = Arc::new(vec![serde_json::json!({"id": "b"})]);

        cache.set_transaction_chunk("2024-01-01", "2024-01-31", None, first);
        assert_eq!(cache.transaction_chunk_count_for_test(), 1);

        // The first chunk expires immediately (TTL 0). Storing a second chunk
        // removes the expired first entry (R1.5) instead of only skipping it,
        // leaving just the second one.
        std::thread::sleep(std::time::Duration::from_millis(50));
        cache.set_transaction_chunk("2024-02-01", "2024-02-29", None, second);

        // The expired first chunk was removed, not merely skipped: the cache
        // holds only the second chunk instead of growing to two.
        assert_eq!(cache.transaction_chunk_count_for_test(), 1);
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", None)
            .is_none());
    }

    #[test]
    fn test_clear_all_drops_transaction_chunk_cache() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);
        let data: Arc<Vec<serde_json::Value>> = Arc::new(vec![serde_json::json!({"id": "1"})]);

        cache.set_transaction_chunk("2024-01-01", "2024-01-31", None, data);
        assert_eq!(cache.transaction_chunk_count_for_test(), 1);

        cache.clear_all();

        assert_eq!(cache.transaction_chunk_count_for_test(), 0);
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", None)
            .is_none());
    }

    #[test]
    fn test_in_flight_chunk_get_or_insert_shares_one_arc_per_key() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);

        let (first, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        let (second, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        // Same key -> the same Arc, so one download serves every caller.
        assert!(Arc::ptr_eq(&first, &second));

        // The key is (start, end, type filter): each variation gets its
        // own entry, like the chunk cache key.
        let (filtered, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", Some("withdrawals"));
        assert!(!Arc::ptr_eq(&first, &filtered));
        let (other_month, _generation) =
            cache.in_flight_transaction_chunk("2024-02-01", "2024-02-29", None);
        assert!(!Arc::ptr_eq(&first, &other_month));
        assert_eq!(cache.transaction_in_flight_count_for_test(), 3);
    }

    #[test]
    fn test_in_flight_chunk_removal_drops_entry() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);

        let (first, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        cache.in_flight_transaction_chunk("2024-02-01", "2024-02-29", None);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 2);

        cache.remove_in_flight_transaction_chunk("2024-01-01", "2024-01-31", None, &first);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 1);

        // Idempotent: removing the same key again, and removing a key that
        // was never inserted, are no-ops.
        cache.remove_in_flight_transaction_chunk("2024-01-01", "2024-01-31", None, &first);
        cache.remove_in_flight_transaction_chunk("2099-01-01", "2099-01-31", None, &first);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 1);

        // After removal a new download starts from a fresh cell, not the
        // dropped one.
        let (fresh, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        assert!(!Arc::ptr_eq(&first, &fresh));
        assert_eq!(cache.transaction_in_flight_count_for_test(), 2);

        // Cell identity: the first caller's stale removal leaves the newer
        // cell for the same key alone (issue #123); only the caller whose
        // cell is stored may drop the entry.
        cache.remove_in_flight_transaction_chunk("2024-01-01", "2024-01-31", None, &first);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 2);
        cache.remove_in_flight_transaction_chunk("2024-01-01", "2024-01-31", None, &fresh);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 1);
    }

    #[test]
    fn test_in_flight_chunk_count_tracks_size() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 0);

        let (unfiltered, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        let (filtered, _generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", Some("withdrawals"));
        assert_eq!(cache.transaction_in_flight_count_for_test(), 2);

        cache.remove_in_flight_transaction_chunk("2024-01-01", "2024-01-31", None, &unfiltered);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 1);

        cache.remove_in_flight_transaction_chunk(
            "2024-01-01",
            "2024-01-31",
            Some("withdrawals"),
            &filtered,
        );
        assert_eq!(cache.transaction_in_flight_count_for_test(), 0);
    }

    #[test]
    fn test_clear_all_empties_in_flight_map() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);

        cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", Some("withdrawals"));
        cache.in_flight_transaction_chunk("2024-02-01", "2024-02-29", None);
        assert_eq!(cache.transaction_in_flight_count_for_test(), 3);

        cache.clear_all();

        // Issue #123: clearing the cache also drops the in-flight markers,
        // so no download is awaited across a clear.
        assert_eq!(cache.transaction_in_flight_count_for_test(), 0);
    }

    #[test]
    fn test_clear_all_drops_store_from_pre_clear_generation() {
        let _guard = TEST_MUTEX.lock().unwrap();
        init_test_data_dir();
        let cache = DataCache::new(300);
        let data: Arc<Vec<serde_json::Value>> = Arc::new(vec![serde_json::json!({"id": "1"})]);

        // A download starts on the current generation ...
        let (_in_flight, generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);

        // ... and the cache is cleared while it runs.
        cache.clear_all();

        // The download's result is stale: storing on the pre-clear
        // generation is dropped (issue #123).
        cache.set_transaction_chunk_if_generation(
            generation,
            "2024-01-01",
            "2024-01-31",
            None,
            data.clone(),
        );
        assert_eq!(cache.transaction_chunk_count_for_test(), 0);
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", None)
            .is_none());

        // A download that starts after the clear stores on the new
        // generation.
        let (_in_flight, new_generation) =
            cache.in_flight_transaction_chunk("2024-01-01", "2024-01-31", None);
        assert_ne!(generation, new_generation);
        cache.set_transaction_chunk_if_generation(
            new_generation,
            "2024-01-01",
            "2024-01-31",
            None,
            data,
        );
        assert_eq!(cache.transaction_chunk_count_for_test(), 1);
        assert!(cache
            .get_transaction_chunk("2024-01-01", "2024-01-31", None)
            .is_some());
    }
}
