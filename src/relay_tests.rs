//! How the relay chooses its socket and data directory.

use super::*;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn socket_flag_wins_over_the_environment() {
    let found = explicit_socket(
        &args(&["connect", "--socket", "/a.sock"]),
        Some("/b.sock".into()),
    );
    assert_eq!(found.unwrap(), Some(PathBuf::from("/a.sock")));
    let found = explicit_socket(&args(&["connect"]), Some("/b.sock".into()));
    assert_eq!(found.unwrap(), Some(PathBuf::from("/b.sock")));
}

#[test]
fn empty_environment_value_means_search() {
    assert_eq!(
        explicit_socket(&args(&["connect"]), Some(PathBuf::new())).unwrap(),
        None
    );
    assert_eq!(explicit_socket(&args(&["connect"]), None).unwrap(), None);
}

#[test]
fn socket_flag_without_a_path_is_an_error() {
    assert!(explicit_socket(&args(&["connect", "--socket"]), None).is_err());
}

#[test]
fn data_dir_follows_xdg_then_home() {
    let xdg = plugin_data_dir(Some(Path::new("/x")), Some(Path::new("/home/rue")));
    assert_eq!(xdg.unwrap(), PathBuf::from("/x/ruvi/plugin-data/ruvi-mcp"));
    let home = plugin_data_dir(None, Some(Path::new("/home/rue")));
    assert_eq!(
        home.unwrap(),
        PathBuf::from("/home/rue/.local/share/ruvi/plugin-data/ruvi-mcp")
    );
    assert_eq!(plugin_data_dir(None, None), None);
}
