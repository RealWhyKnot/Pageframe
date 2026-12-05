mod backtrack_dom;
mod canvas_2d;
mod canvas_export;
mod click_and_handlers;
mod document_title;
mod dom;
mod events;
mod http;
mod http_limits;
mod http_streams;
mod images;
mod interfaces;
mod ipc;
mod local_files;
mod location;
mod mutation_observer;
mod observers;
mod preact;
mod selection;
mod url_search_params;
mod wave3;
mod web_apis;

#[test]
fn all_test_files_are_included() {
    let listed = include_str!("all.rs");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        if name != "all" {
            assert!(
                listed
                    .lines()
                    .any(|line| line.trim() == format!("mod {name};")),
                "tests/{name}.rs is not listed in tests/all.rs"
            );
        }
    }
}
