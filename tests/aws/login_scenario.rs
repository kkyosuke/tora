//! Each step launches a fresh tora process against the same isolated AWS state.
use crate::fixture::Fixture;
use std::{fs, process::Command};

fn success(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn initialize(f: &Fixture, name: &str) {
    let output = success(f.command(&["login", name, "--no-shell"]).env(
        "CHECK_ERROR",
        format!("The config profile ({name}) could not be found"),
    ));
    assert!(output.is_empty());
}

fn login_count(f: &Fixture) -> usize {
    f.calls().lines().filter(|line| *line == "login").count()
}

#[test]
fn setup_reuse_logout_and_reauthenticate_are_scoped_to_one_profile() {
    let f = Fixture::new();
    initialize(&f, "personal");
    initialize(&f, "work");
    let identity = success(&mut f.command(&["status", "personal"]));
    assert!(identity.contains("arn:aws:iam::123456789012:user/personal\n"));
    assert!(identity.contains("Profile type: AWS console login"));
    let export = success(&mut f.command(&["login", "personal", "-e"]));
    assert!(export.ends_with("export AWS_PROFILE='personal'\n"));
    assert_eq!(login_count(&f), 2);

    success(&mut f.command(&["logout", "personal"]));
    let expired = f.command(&["status", "personal"]).output().unwrap();
    assert!(!expired.status.success());
    assert!(String::from_utf8_lossy(&expired.stderr).contains("tora aws login personal"));
    assert!(success(&mut f.command(&["status", "work"])).contains("user/work\n"));
    assert_eq!(login_count(&f), 2, "status must not reauthenticate");

    let args = ["exec", "-l", "personal", "--", "shell", "run"];
    for _ in 0..2 {
        let child = success(&mut f.command(&args));
        assert!(child.starts_with("shell:run:personal\n"));
        assert!(!child.contains("login output"));
    }
    assert_eq!(login_count(&f), 3, "only the first exec should log in");
    assert_eq!(success(&mut f.command(&["status", "personal"])), identity);
    assert_eq!(
        fs::read_to_string(f.0.join("tora/aws-profile-history")).unwrap(),
        "personal\nwork\n"
    );
}

#[test]
fn failed_logout_and_failed_reauthentication_preserve_the_previous_state() {
    let f = Fixture::new();
    initialize(&f, "personal");
    let failed = f
        .command(&["logout", "personal"])
        .env("LOGOUT_STATUS", "4")
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("aws logout failed"));
    assert!(success(&mut f.command(&["status", "personal"])).contains("user/personal\n"));

    success(&mut f.command(&["logout", "personal"]));
    initialize(&f, "work");
    let args = ["exec", "-l", "personal", "--", "shell", "run"];
    let failed = f.command(&args).env("VERIFY_STATUS", "1").output().unwrap();
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty(), "the child command must not start");
    assert_eq!(
        fs::read_to_string(f.0.join("tora/aws-profile-history")).unwrap(),
        "work\npersonal\n"
    );
    assert!(
        !f.command(&["status", "personal"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(success(&mut f.command(&args)).starts_with("shell:run:personal\n"));
    assert_eq!(login_count(&f), 4);
}
