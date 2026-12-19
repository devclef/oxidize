use actix_web::{web, App, HttpServer};
use log::info;
use oxidize::client::FireflyClient;
use oxidize::config::Config;
use oxidize::handlers;
use oxidize::storage;

#[actix_web::main]
async fn main() -> std::io::Result<()> {
    env_logger::init_from_env(env_logger::Env::new().default_filter_or("info"));

    let config = Config::from_env();
    let host = config.host.clone();
    let port = config.port;

    info!("Starting server at http://{}:{}", host, port);
    info!("Auto-fetch accounts: {}", config.auto_fetch_accounts);
    info!("Data directory: {}", config.data_dir);

    // Initialize storage with data directory
    storage::init_data_dir(config.data_dir.clone());

    let firefly_client = web::Data::new(
        FireflyClient::new(config.clone())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?,
    );

    HttpServer::new(move || {
        App::new()
            .app_data(firefly_client.clone())
            .app_data(web::Data::new(config.clone()))
            .service(handlers::account::get_accounts)
            .service(handlers::account::export_accounts_csv)
            .service(handlers::account::get_balance_history)
            .service(handlers::account::refresh_accounts)
            .service(handlers::account::refresh_balance_history)
            .service(handlers::account::refresh_all)
            .service(handlers::account::get_earned_spent)
            .service(handlers::account::get_earned_spent_since)
            .service(handlers::account::get_saved_this_month)
            .service(handlers::account::get_expenses_by_category)
            .service(handlers::account::get_net_worth)
            .service(handlers::account::get_budget_spent)
            .service(handlers::account::get_budget_spent_history)
            .service(handlers::account::get_budget_breakdown)
            .service(handlers::account::refresh_budget_spent)
            .service(handlers::account::get_budget_list)
            .service(handlers::account::get_budget_comparison)
            .service(handlers::account::get_card_paydown)
            .service(handlers::account::refresh_card_paydown)
            .service(handlers::category::get_category_list)
            .service(handlers::category::get_subcategory_spend)
            .service(handlers::dashboard::dashboard)
            .service(handlers::budget_comparison::budget_comparison)
            .service(handlers::avg_cost::avg_cost_page)
            .service(handlers::avg_cost::get_avg_cost)
            .service(handlers::widget::list_widgets)
            .service(handlers::widget::create_widget)
            .service(handlers::widget::update_widget)
            .service(handlers::widget::delete_widget)
            .service(handlers::group::list_groups)
            .service(handlers::group::create_group)
            .service(handlers::group::update_group)
            .service(handlers::group::delete_group)
            .service(handlers::label::labels_page)
            .service(handlers::label::list_labels)
            .service(handlers::label::create_label)
            .service(handlers::label::update_label)
            .service(handlers::label::delete_label)
            .service(handlers::label::get_label_budget_composition_api)
            .service(handlers::label::get_label_spend_api)
            .service(handlers::label::get_unlabeled_categories_api)
            .service(handlers::label::get_label_transactions_api)
            .service(handlers::dashboard_api::list_dashboards)
            .service(handlers::dashboard_api::get_dashboard_widgets)
            .service(handlers::dashboard_api::create_dashboard)
            .service(handlers::dashboard_api::update_dashboard)
            .service(handlers::dashboard_api::delete_dashboard)
            .route("/", web::get().to(handlers::index::index))
            .route("/api/manifest", web::get().to(handlers::index::manifest))
            .service(handlers::index::favicon)
            .service(handlers::index::service_worker)
            .service(handlers::sankey::sankey_page)
            .service(handlers::sankey::get_sankey_flows)
            .service(handlers::settings::settings_page)
            .service(handlers::settings::get_settings_api)
            .service(handlers::settings::update_settings_api)
            .service(handlers::settings::test_firefly_api)
            .service(handlers::summary::summary_page)
            .service(handlers::summary::get_month_summary_api)
            .service(handlers::reimbursement::reimbursements_page)
            .service(handlers::reimbursement::get_reimbursements_summary_api)
            .service(handlers::reimbursement::refresh_reimbursements)
            .service(handlers::subscription::get_subscriptions)
            .service(handlers::subscription::get_subscription_groups)
            .service(handlers::subscription::get_subscription_spend)
            .service(actix_files::Files::new("/static", "./static"))
    })
    .bind((host, port))?
    .run()
    .await
}
