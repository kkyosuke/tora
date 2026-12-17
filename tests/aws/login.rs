use crate::fixture::{Fixture, ssm_calls};
use std::fs;

const MISSING: &str = "aws: [ERROR]: The config profile (example) could not be found";
const NO_TOKEN: &str = "aws: [ERROR]: Error loading login session token: Unable to load a existing login session for session example, Please reauthenticate with 'aws login'.";
const EXPIRED: &str = "Your session has expired or credentials have changed. Please reauthenticate using 'aws login'.";
const STS: &str = "sts\nget-caller-identity\n--profile\nexample\n";

#[test]
fn first_console_login_checks_identity_before_exporting_and_remembers_profile() {
    let f = Fixture::new();
    let output = f
        .command(&["login", "example", "-r", "ap-northeast-1", "--remote", "-e"])
        .env("AWS_PROFILE", "other")
        .env("AWS_REGION", "us-east-1")
        .env("CHECK_ERROR", MISSING)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let export = String::from_utf8(output.stdout).unwrap();
    assert!(export.contains("export AWS_PROFILE='example'"));
    assert!(
        export.contains("export AWS_REGION='ap-northeast-1' AWS_DEFAULT_REGION='ap-northeast-1'")
    );
    assert!(!export.contains("login output"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("login output"));
    assert_eq!(
        f.calls(),
        format!("{STS}login\n--profile\nexample\n--region\nap-northeast-1\n--remote\n{STS}")
    );
    assert_eq!(
        fs::read_to_string(f.0.join("tora/aws-profile-history")).unwrap(),
        "example\n"
    );
}

#[test]
fn login_uses_existing_sso_flow_and_menu_or_reuses_valid_credentials() {
    let f = Fixture::new();
    let output = f.input(&["login", "-s", "--remote"], "2\n");
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("shell:-i:dev"));
    assert!(
        f.calls()
            .ends_with("sso\nlogin\n--profile\ndev\n--no-browser\n--use-device-code\n")
    );

    let f = Fixture::new();
    let output = f
        .command(&["login", "--no-shell"])
        .env("AWS_PROFILE", "example")
        .env("CHECK_STATUS", "0")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(f.calls(), STS);
}

#[test]
fn console_profiles_reauthenticate_in_existing_workflows() {
    for (args, error) in [
        (vec!["login", "example", "--no-browser"], NO_TOKEN),
        (vec!["sso", "example", "--use-device-code"], EXPIRED),
        (
            vec!["exec", "-l", "example", "--no-browser", "--", "shell", "-i"],
            "An error occurred (ExpiredToken)",
        ),
    ] {
        let f = Fixture::new();
        let output = f
            .command(&args)
            .env("CHECK_ERROR", error)
            .env("LOGIN_SESSION", "private-session")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            f.calls(),
            format!(
                "{STS}--profile\nexample\nconfigure\nget\nlogin_session\nlogin\n--profile\nexample\n--remote\n{STS}"
            )
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("shell:-i:example"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-session"));
    }
}

#[test]
fn failed_or_declined_console_login_never_exports_or_starts_a_shell() {
    for flag in ["LOGIN_STATUS", "VERIFY_STATUS"] {
        for args in [vec!["login", "example"], vec!["login", "example", "-e"]] {
            let f = Fixture::new();
            let output = f
                .command(&args)
                .env("CHECK_ERROR", MISSING)
                .env(flag, "1")
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(f.calls().contains("login\n--profile\nexample\n"));
            assert!(output.stdout.is_empty());
            assert!(!f.0.join("tora/aws-profile-history").exists());
        }
    }
}

#[test]
fn only_explicit_login_can_initialize_a_profile_and_unrelated_errors_stop() {
    for (args, message) in [
        (vec!["exec", "-l", "example", "--", "shell"], MISSING),
        (vec!["sso", "example"], MISSING),
        (
            vec!["login", "example"],
            "The config profile (base) could not be found",
        ),
        (
            vec!["login", "example"],
            "Could not connect to the endpoint URL",
        ),
        (
            vec!["login", "example"],
            "Error loading login session token: permission denied",
        ),
        (
            vec!["login", "example"],
            "Unable to create or refresh login credentials due to insufficient permissions.",
        ),
    ] {
        let f = Fixture::new();
        let output = f
            .command(&args)
            .env("CHECK_ERROR", message)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(f.calls(), STS);
    }
}

#[test]
fn status_and_logout_distinguish_console_sessions_without_logging_in() {
    for valid in [false, true] {
        let f = Fixture::new();
        let output = f
            .command(&["status", "example"])
            .env("CHECK_STATUS", if valid { "0" } else { "1" })
            .env("CHECK_ERROR", NO_TOKEN)
            .env("LOGIN_SESSION", "private-session")
            .output()
            .unwrap();
        assert_eq!(output.status.success(), valid);
        let report = String::from_utf8(output.stdout).unwrap();
        assert!(report.contains("Profile type: AWS console login"));
        assert!(!report.contains("SSO expires:"));
        assert!(!report.contains("private-session"));
        if !valid {
            assert!(String::from_utf8_lossy(&output.stderr).contains("tora aws login example"));
        }
        assert!(!f.calls().lines().any(|line| line == "login"));
    }
    for console in [true, false] {
        let f = Fixture::new();
        let output = f
            .command(&["logout", "example"])
            .env("LOGIN_SESSION", if console { "session" } else { "" })
            .output()
            .unwrap();
        assert_eq!(output.status.success(), console);
        assert_eq!(f.calls().contains("logout\n--profile\nexample\n"), console);
        assert!(!f.calls().contains("sso\nlogout"));
    }
}

#[test]
fn instance_connections_verify_the_new_console_session_before_connecting() {
    for args in [
        vec!["ssm", "example", "-t", "i-0aaa"],
        vec!["tunnel", "example", "-t", "i-0aaa", "-r", "db:5440"],
    ] {
        let f = Fixture::new();
        let output = f
            .command(&args)
            .env("CHECK_ERROR", NO_TOKEN)
            .env("LOGIN_SESSION", "session")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(ssm_calls(&f), ["sts", "login", "sts", "start-session"]);
        assert!(!f.calls().contains("sso\nlogin"));
    }
}

#[test]
fn generic_errors_respect_profile_configuration() {
    let missing = "aws: [ERROR]: An error occurred (NoCredentials): Unable to locate credentials.";
    for (key, value, expected) in [
        ("SSO_SESSION", "corp", "sso\nlogin"),
        (
            "SSO_START_URL",
            "https://example.awsapps.com/start",
            "sso\nlogin",
        ),
        ("LOGIN_SESSION", "session", "login"),
        ("LOGIN_SESSION", "", "login"),
    ] {
        let f = Fixture::new();
        let output = f
            .command(&["login", "example", "--no-shell"])
            .env("CHECK_ERROR", missing)
            .env(key, value)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(
            f.calls()
                .contains(&format!("\n{expected}\n--profile\nexample\n"))
        );
        assert_eq!(f.calls().contains("sso\nlogin"), expected == "sso\nlogin");
    }

    for error in ["An error occurred (ExpiredToken)", NO_TOKEN] {
        let f = Fixture::new();
        let output = f
            .command(&["login", "example", "-e"])
            .env("CHECK_ERROR", error)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!f.calls().lines().any(|line| line == "login"));
    }
}

#[test]
fn missing_credentials_only_allow_initial_setup_from_login() {
    for args in [
        vec!["sso", "example", "--export"],
        vec!["exec", "-l", "example", "--", "shell", "run"],
        vec!["ssm", "example", "-t", "i-0aaa"],
        vec!["tunnel", "example", "-t", "i-0aaa", "-r", "db:5440"],
    ] {
        let f = Fixture::new();
        let output = f
            .command(&args)
            .env("CHECK_ERROR", "Unable to locate credentials.")
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("Unable to locate credentials"));
        assert!(output.stdout.is_empty());
        assert!(!f.calls().lines().any(|line| line == "login"));
        assert!(!f.0.join("tora/aws-profile-history").exists());
    }
}

#[test]
fn console_profile_alone_never_turns_unrelated_errors_into_login() {
    for error in [
        "Error loading login session token: permission denied",
        "Unknown credential provider. Please reauthenticate with 'aws login'.",
        "An error occurred (AccessDenied) when calling AssumeRole",
        "Could not connect to the endpoint URL",
    ] {
        let f = Fixture::new();
        let output = f
            .command(&["login", "example", "--export"])
            .env("LOGIN_SESSION", "session")
            .env("CHECK_ERROR", error)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{error}");
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(error));
        assert_eq!(f.calls(), STS);
    }
}

#[test]
fn invalid_region_is_rejected_before_any_aws_call() {
    for region in ["", "ap-northeast 1", "ap-northeast-1\n", "us_EAST_1"] {
        let f = Fixture::new();
        let output = f
            .command(&["login", "example", "-r", region, "--export"])
            .env("CHECK_ERROR", MISSING)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{region:?}");
        assert!(output.stdout.is_empty());
        assert!(f.calls().is_empty());
    }
}
