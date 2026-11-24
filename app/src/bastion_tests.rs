use super::*;

fn relay() -> Bastion {
    Bastion {
        name: "relay00".to_owned(),
        host: "relay00.example.com".to_owned(),
        user: "me".to_owned(),
        port: None,
        ssh_options: vec!["HostKeyAlgorithms=+ssh-rsa".to_owned()],
    }
}

#[test]
fn a_bastion_is_reached_through_one_shared_connection() {
    // Read back the way the shell will, since the command is quoted for it.
    let words = shell_words::split(&relay().ssh_command()).expect("a shell command");
    // `command` keeps the shell's ssh wrapper from turning the login into an exec request.
    assert_eq!(
        words[..4],
        ["command", "ssh", "-o", "HostKeyAlgorithms=+ssh-rsa"]
    );
    assert!(words.windows(2).any(|pair| pair == ["-o", "ControlMaster=auto"]));
    assert!(words.windows(2).any(|pair| pair == ["-o", "ControlPersist=8h"]));
    assert_eq!(words.last().map(String::as_str), Some("me@relay00.example.com"));
}

#[test]
fn only_a_bastion_that_needs_signing_in_asks_for_a_code() {
    assert!(relay().tab_config(true).params.contains_key(OTP_PARAM));
    assert!(relay().tab_config(false).params.is_empty());
}

#[test]
fn a_held_code_is_given_out_once_and_expires() {
    let account = "once@example.com";
    pending_codes().insert(account.to_owned(), ("123456".to_owned(), Instant::now()));
    assert_eq!(take_code(account), Some("123456".to_owned()));
    // A second prompt means the first try failed; it is not tried again.
    assert_eq!(take_code(account), None);

    let stale = Instant::now() - CODE_LIFETIME - Duration::from_secs(1);
    pending_codes().insert(account.to_owned(), ("654321".to_owned(), stale));
    assert_eq!(take_code(account), None);
}

#[test]
fn the_bastion_list_is_read_from_toml() {
    let file: BastionsFile = toml::from_str(
        r#"
        [[bastions]]
        name = "relay00"
        host = "relay00.example.com"
        user = "me"
        ssh_options = ["HostKeyAlgorithms=+ssh-rsa"]

        [[bastions]]
        name = "relay01"
        host = "relay01.example.com"
        user = "me"
        port = 2222
        "#,
    )
    .expect("valid list");
    assert_eq!(file.bastions[0], relay());
    assert_eq!(file.bastions[1].port, Some(2222));
    let words = shell_words::split(&file.bastions[1].ssh_command()).expect("a shell command");
    assert!(words.windows(2).any(|pair| pair == ["-p", "2222"]));
}
