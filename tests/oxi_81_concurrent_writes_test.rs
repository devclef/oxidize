// Integration test for issue #81 (requirement R1.3): several threads
// creating and updating widgets against one database at the same time
// must all succeed. The 5s busy timeout and WAL mode (set in
// src/storage/mod.rs) keep concurrent writers from failing at once with
// SQLITE_BUSY.
//
// DATA_DIR is a process-wide OnceLock, so the storage layer is
// initialised once per test binary against a unique temp directory under
// std::env::temp_dir() (the tempfile crate is not a dev-dependency and
// Cargo.toml is out of this ticket's scope), following the pattern in
// tests/settings_test.rs.
use oxidize::models::widget::Widget;
use oxidize::storage::Storage;
use std::sync::Arc;
use std::sync::Barrier;
use std::sync::Once;

fn init_storage_once() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let dir =
            std::env::temp_dir().join(format!("oxidize-oxi-81-concurrent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        oxidize::storage::init_data_dir(dir.to_string_lossy().to_string());
    });
}

fn make_widget(id: &str) -> Widget {
    Widget {
        id: id.to_string(),
        name: format!("Concurrent widget {}", id),
        accounts: vec!["acc-1".to_string()],
        group_ids: vec![],
        budget_ids: vec![],
        budget_names: vec![],
        parent_categories: vec![],
        subcategories: vec![],
        exclude_categories: vec![],
        exclude_budgets: vec![],
        category_graph_mode: None,
        start_date: None,
        end_date: None,
        interval: None,
        chart_mode: None,
        earned_chart_type: None,
        widget_type: None,
        chart_options: None,
        display_order: 0,
        width: 12,
        chart_height: 300,
        dashboard_ids: vec![],
        date_range_source: None,
        sankey_flow_type: None,
        chart_type: None,
        include_unlabeled: None,
        subscription_ids: vec![],
        subscription_group_ids: vec![],
        subscription_split_groups: None,
        budget_breakdown_by: None,
        relative_range: None,
        round_end_mode: None,
        created_at: None,
        updated_at: None,
    }
}

#[test]
fn test_concurrent_widget_create_and_update() {
    init_storage_once();

    const THREAD_COUNT: usize = 8;
    const UPDATES_PER_THREAD: usize = 3;

    // Hold every thread until all are spawned, so the writes overlap.
    let barrier = Arc::new(Barrier::new(THREAD_COUNT));

    let handles: Vec<_> = (0..THREAD_COUNT)
        .map(|i| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();

                let id = format!("concurrent-widget-{}", i);
                let mut widget = make_widget(&id);
                let mut results: Vec<Result<(), String>> =
                    Vec::with_capacity(1 + UPDATES_PER_THREAD);

                results.push(Storage::create_widget(&widget));
                for round in 1..=UPDATES_PER_THREAD {
                    widget.name = format!("{} update {}", id, round);
                    results.push(Storage::update_widget(&widget));
                }

                results
            })
        })
        .collect();

    let mut all_results = Vec::new();
    for handle in handles {
        all_results.extend(handle.join().expect("worker thread panicked"));
    }

    assert_eq!(
        all_results.len(),
        THREAD_COUNT * (1 + UPDATES_PER_THREAD),
        "every thread must run its create and updates"
    );
    for (i, result) in all_results.iter().enumerate() {
        assert!(result.is_ok(), "write {} failed: {:?}", i, result);
    }
}
