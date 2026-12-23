//! How the relay chooses its socket and data directory.

use std::io::Write as _;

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

#[test]
fn relay_stream_flushes_frames_immediately_and_stops_on_eof() {
    use std::io::BufRead as _;
    use std::time::Duration;

    let (mut src_write, mut src_read) = UnixStream::pair().unwrap();
    let (dst_read, mut dst_write) = UnixStream::pair().unwrap();
    dst_read
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();

    let relay = thread::spawn(move || relay_stream(&mut src_read, &mut dst_write));
    writeln!(
        src_write,
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}}"
    )
    .unwrap();
    src_write.flush().unwrap();

    let mut line = String::new();
    let mut reader = io::BufReader::new(dst_read);
    reader.read_line(&mut line).unwrap();
    assert_eq!(line, "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");

    drop(src_write);
    relay.join().unwrap().unwrap();
}
