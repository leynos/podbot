//! Unit tests for `podbot ps` table rendering.

use rstest::{fixture, rstest};

use super::*;

/// A representative managed container; tests override only the fields their
/// scenario exercises.
#[fixture]
fn summary() -> ContainerSummary {
    ContainerSummary {
        id: String::from("0123456789abcdef"),
        name: String::from("podbot-one"),
        image: String::from("ghcr.io/example/podbot:latest"),
        state: String::from("running"),
        status: String::from("Up 2 minutes"),
        created_unix_seconds: Some(0),
        repository: Some(String::from("owner/name")),
        branch: Some(String::from("main")),
    }
}

#[test]
fn empty_listing_renders_friendly_message() {
    assert_eq!(
        render_container_table(&[]),
        "No podbot containers are running."
    );
}

#[rstest]
fn table_starts_with_headings(summary: ContainerSummary) {
    let rendered = render_container_table(&[summary]);

    let heading = rendered.lines().next().expect("table should have headings");
    assert!(heading.starts_with("CONTAINER ID"));
    assert!(heading.contains("REPOSITORY"));
    assert!(heading.ends_with("CREATED"));
}

#[rstest]
fn identifiers_are_truncated_to_twelve_characters(summary: ContainerSummary) {
    let rendered = render_container_table(&[summary]);

    let row = rendered.lines().nth(1).expect("table should have one row");
    assert!(row.starts_with("0123456789ab"));
    assert!(!row.contains("0123456789abcdef"));
}

#[rstest]
fn missing_labels_render_as_dashes(mut summary: ContainerSummary) {
    summary.repository = None;
    summary.branch = None;

    let rendered = render_container_table(&[summary]);

    let row = rendered.lines().nth(1).expect("table should have one row");
    assert!(row.contains(" - "), "row should contain a dash cell: {row}");
}

#[rstest]
fn control_characters_cannot_start_a_new_table_line(mut summary: ContainerSummary) {
    summary.repository = Some(String::from("owner/name\npodbot-fake"));
    summary.status = String::from("Up\t2 minutes");

    let rendered = render_container_table(&[summary]);

    assert_eq!(
        rendered.lines().count(),
        2,
        "one header and one record are expected: {rendered}"
    );
    assert!(
        rendered.contains("owner/name\\npodbot-fake"),
        "newline should be escaped: {rendered}"
    );
    assert!(
        rendered.contains("Up\\t2 minutes"),
        "tab should be escaped: {rendered}"
    );
}

#[test]
fn created_timestamp_is_rendered_as_utc() {
    assert_eq!(render_created(Some(0)), "1970-01-01 00:00:00");
    assert_eq!(render_created(None), "-");
}
