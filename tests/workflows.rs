//! Checks on the GitHub Actions workflows that no pull request run covers.

use std::path::Path;

fn workflow_text(workflow: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".github/workflows")
        .join(workflow);
    std::fs::read_to_string(&path).unwrap()
}

fn concurrency_group(workflow: &str) -> String {
    workflow_text(workflow)
        .lines()
        .find_map(|line| line.trim().strip_prefix("group: "))
        .unwrap()
        .to_owned()
}

fn job_if(workflow: &str, job: &str) -> String {
    let text = workflow_text(workflow);
    let mut lines = text.lines();
    assert!(
        lines.any(|line| line.trim_end() == "jobs:"),
        "{workflow} is missing a top-level jobs: section"
    );

    let job_header = format!("  {job}:");
    let mut in_job = false;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !in_job {
            if !line.starts_with(' ') {
                break;
            }
            if line.trim_end() == job_header {
                in_job = true;
            }
            continue;
        }
        if !line.starts_with("    ") || line.trim_end() == "    steps:" {
            break;
        }
        if let Some(expr) = line.strip_prefix("    if:") {
            return expr.trim().to_owned();
        }
    }
    panic!("{workflow} jobs.{job} is missing an if: condition");
}

/// `release.yml` calls `ci.yml`, where `github.workflow` is the caller's
/// name. A shared group makes GitHub cancel the CI job as a deadlock, so a
/// version tag would never publish.
#[test]
fn release_and_the_ci_it_calls_use_different_concurrency_groups() {
    assert!(concurrency_group("ci.yml").contains("github.workflow"));
    assert!(!concurrency_group("release.yml").contains("github.workflow"));
}

/// `release.yml` allows manual `workflow_dispatch` runs, so `jobs.publish`
/// must require a `push` event on a `v*` tag to keep manual runs as dry runs.
#[test]
fn publish_job_only_runs_on_tag_push() {
    let expr = job_if("release.yml", "publish");
    assert!(
        expr.contains("github.event_name == 'push'"),
        "release.yml jobs.publish must require push events: {expr}"
    );
    assert!(
        expr.contains("startsWith(github.ref, 'refs/tags/v')"),
        "release.yml jobs.publish must require a v* tag ref: {expr}"
    );
}

/// GitHub Actions isolates pull request caches from version tags and `main`,
/// so saving caches on pull requests wastes quota while leaving tags cold.
#[test]
fn release_caches_save_on_main_and_tags_only() {
    let text = workflow_text("release.yml");
    let rust_cache_steps = text
        .lines()
        .filter(|line| {
            line.trim()
                .trim_start_matches("- ")
                .starts_with("uses: Swatinem/rust-cache")
        })
        .count();
    let save_ifs: Vec<&str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("save-if:"))
        .map(str::trim)
        .collect();

    assert_ne!(rust_cache_steps, 0);
    assert_eq!(save_ifs.len(), rust_cache_steps);
    for expr in save_ifs {
        assert!(
            !expr.contains("pull_request"),
            "release.yml must not save caches on pull requests: {expr}"
        );
        assert!(
            !expr.eq_ignore_ascii_case("false"),
            "release.yml must not disable cache saving: {expr}"
        );
        assert!(
            expr.contains("refs/heads/main"),
            "release.yml must allow saving caches on main: {expr}"
        );
        assert!(
            expr.contains("refs/tags/"),
            "release.yml must allow saving caches on tags: {expr}"
        );
    }
}
