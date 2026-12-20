pub mod account;
pub mod avg_cost;
pub mod settings;
pub mod subscription;

use actix_web::HttpResponse;

use crate::models::Exclusions;

/// Parse `exclude_categories[]` / `exclude_budgets[]` (and their
/// bracket-less variants) from a decoded query string into an `Exclusions`.
pub fn parse_exclusions(params: &[(String, String)]) -> Exclusions {
    let mut categories = Vec::new();
    let mut budgets = Vec::new();
    for (k, v) in params {
        match k.as_str() {
            "exclude_categories[]" | "exclude_categories" => categories.push(v.clone()),
            "exclude_budgets[]" | "exclude_budgets" => budgets.push(v.clone()),
            _ => {}
        }
    }
    Exclusions::new(categories, budgets)
}
pub mod budget_comparison;
pub mod category;
pub mod dashboard;
pub mod dashboard_api;
pub mod group;
pub mod index;
pub mod label;
pub mod widget;

pub mod reimbursement;
pub mod sankey;
pub mod summary;

/// Remove one nav link (plain and `class="active"` variants) from a
/// page's HTML. Pure helper so it can be tested without a database.
pub fn strip_nav_link(html: &str, href: &str, label: &str) -> String {
    html.replace(
        &format!(r#"<a href="{href}" class="active">{label}</a>"#),
        "",
    )
    .replace(&format!(r#"<a href="{href}">{label}</a>"#), "")
}

/// Remove the "Monthly Summary" nav link from a page's HTML. Pure helper so
/// it can be tested without a database.
pub fn strip_summary_nav(html: &str) -> String {
    strip_nav_link(html, "/summary", "Monthly Summary")
}

/// Remove the nav links of all optional features that are disabled in the
/// runtime settings. Links of enabled features are kept. When settings
/// cannot be read, only links whose built-in default is off (Monthly
/// Summary) are stripped — the other pages would be served anyway.
pub fn hide_disabled_nav(html: &str) -> String {
    match crate::storage::Storage::get_settings() {
        Ok(s) => {
            let mut out = html.to_string();
            if !s.monthly_summary_enabled {
                out = strip_nav_link(&out, "/summary", "Monthly Summary");
            }
            if !s.reimbursements_enabled {
                out = strip_nav_link(&out, "/reimbursements", "Reimbursements");
            }
            if !s.budget_comparison_enabled {
                out = strip_nav_link(&out, "/budget-comparison", "Budget Comparison");
            }
            if !s.avg_cost_enabled {
                out = strip_nav_link(&out, "/avg-cost", "Avg Cost");
            }
            if !s.labels_enabled {
                out = strip_nav_link(&out, "/labels", "Spending Labels");
            }
            out
        }
        Err(_) => strip_summary_nav(html),
    }
}

/// Build a small standalone HTML page for a feature that has been switched off.
pub fn feature_disabled_page(name: &str) -> HttpResponse {
    let name = escape_html(name);
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>{name} is switched off</title>
  <script src="/static/theme.js"></script>
  <link rel="stylesheet" href="/static/style.css">
</head>
<body>
  <main>
    <h1>{name} is switched off</h1>
    <p>You can switch it back on in <a href="/settings">Settings</a>.</p>
  </main>
</body>
</html>
"#
    );

    HttpResponse::NotFound()
        .content_type("text/html; charset=utf-8")
        .body(html)
}

/// Escape a feature name before inserting it into the disabled-feature page.
fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod feature_disabled_page_tests {
    use actix_web::body::to_bytes;
    use actix_web::http::{header::CONTENT_TYPE, StatusCode};

    use super::feature_disabled_page;

    #[actix_web::test]
    async fn feature_disabled_page_response() {
        let response = feature_disabled_page("Monthly Summary");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers().get(CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
    }

    #[actix_web::test]
    async fn feature_disabled_page_required_html() {
        let response = feature_disabled_page("Monthly Summary");
        let body = to_bytes(response.into_body()).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();

        assert!(html.contains("<h1>Monthly Summary is switched off</h1>"));
        assert!(html.contains(r#"<script src="/static/theme.js"></script>"#));
        assert!(html.contains(r#"<link rel="stylesheet" href="/static/style.css">"#));
        assert!(html.contains(r#"<a href="/settings">"#));
        assert!(html.contains("You can switch it back on in"));
    }

    #[actix_web::test]
    async fn feature_disabled_page_escapes_name() {
        let response = feature_disabled_page(r#"<script>alert("x")</script> & 'summary'"#);
        let body = to_bytes(response.into_body()).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();

        assert!(html.contains(
            "<h1>&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;summary&#39; is switched off</h1>"
        ));
        assert!(!html.contains("<h1><script>"));
    }
}
