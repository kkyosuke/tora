use super::{Settings, aws_error, explicit_command, profile};
use std::{
    io,
    process::{Command, Output, Stdio},
};

pub(super) fn logout(profile: Option<&str>, settings: &Settings) -> io::Result<()> {
    if let Some(profile) = profile {
        profile::validate_profile(profile)?;
        if settings.configured(profile, "login_session").is_none() {
            return Err(io::Error::other(format!(
                "profile {profile:?} has no console login session; no sessions were logged out"
            )));
        }
        let status = settings
            .profile_command(profile)
            .args(["logout", "--profile", profile])
            .status()
            .map_err(aws_error)?;
        return if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "aws logout failed for profile {profile:?}: {status}"
            )))
        };
    }

    eprintln!(
        "Logging out ALL cached AWS SSO sessions across all profiles. For console login, use tora aws logout PROFILE."
    );
    let status = settings
        .command()
        .args(["sso", "logout"])
        .status()
        .map_err(aws_error)?;
    if !status.success() {
        return Err(io::Error::other(format!("aws sso logout failed: {status}")));
    }
    println!("Logged out all cached SSO sessions. Parent shell environment is unchanged.");
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LoginMode {
    Existing,
    AllowSetup,
}

fn check_credentials(profile: &str, settings: &Settings) -> io::Result<Output> {
    settings
        .profile_command(profile)
        .args(["sts", "get-caller-identity", "--profile", profile])
        .stdout(Stdio::null())
        .output()
        .map_err(aws_error)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AuthState {
    Valid,
    NeedsSso,
    NeedsConsole,
}

// AWS CLI reports local cache failures as text. Only known authentication
// failures should trigger a browser. Never turn a broken source_profile into
// a new console login for the role that depends on it.
pub(super) fn auth_state(
    profile: &str,
    settings: &Settings,
    output: &Output,
    mode: LoginMode,
) -> io::Result<AuthState> {
    if output.status.success() {
        return Ok(AuthState::Valid);
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let error = error.trim();
    let message = error.strip_prefix("aws: [ERROR]: ").unwrap_or(error);
    if mode == LoginMode::AllowSetup
        && message == format!("The config profile ({profile}) could not be found")
    {
        return Ok(AuthState::NeedsConsole);
    }

    let message = message.to_ascii_lowercase();
    let expired = message.contains("(expiredtoken)") || message.contains("(expiredtokenexception)");
    if message.contains("token has expired and refresh failed")
        || message.contains(
            "sso session associated with this profile has expired or is otherwise invalid",
        )
        || (message.contains("error loading sso token") && message.contains("does not exist"))
        || message.contains("(invalidgrantexception)")
        || ((expired || message.contains("(unauthorizedexception)"))
            && message.contains("getrolecredentials"))
    {
        return Ok(AuthState::NeedsSso);
    }

    let no_credentials = message
        .starts_with("an error occurred (nocredentials): unable to locate credentials.")
        || message.starts_with("unable to locate credentials.");
    let console = (message.contains("error loading login session token:")
        && message.contains("reauthenticate with 'aws login'"))
        || message.contains("session has expired or credentials have changed. please reauthenticate using 'aws login'");
    if (console || expired || no_credentials)
        && settings.configured(profile, "login_session").is_some()
    {
        return Ok(AuthState::NeedsConsole);
    }
    // Generic STS errors can also come from a static key or a different provider.
    if expired || no_credentials {
        if settings.sso_key(profile).is_some() {
            return Ok(AuthState::NeedsSso);
        }
        if no_credentials && mode == LoginMode::AllowSetup {
            return Ok(AuthState::NeedsConsole);
        }
    }
    Err(check_error(profile, output))
}

fn check_error(profile: &str, output: &Output) -> io::Error {
    io::Error::other(format!(
        "AWS authentication check failed for profile {profile:?}: {}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

pub(super) fn ensure_login(
    profile: &str,
    settings: &Settings,
    mode: LoginMode,
    no_browser: bool,
    use_device_code: bool,
) -> io::Result<()> {
    let output = check_credentials(profile, settings)?;
    let label = format!("profile {profile:?}");
    match auth_state(profile, settings, &output, mode)? {
        AuthState::Valid => {
            eprintln!("AWS credentials are valid for {label}; skipping login.");
            Ok(())
        }
        AuthState::NeedsSso => sso_login(
            settings.profile_command(profile),
            &["--profile", profile],
            &label,
            no_browser,
            use_device_code,
        ),
        AuthState::NeedsConsole => {
            let mut command = settings.profile_command(profile);
            command.args(["login", "--profile", profile]);
            if let Some(region) = &settings.region {
                command.args(["--region", region]);
            }
            if no_browser || use_device_code {
                command.arg("--remote");
            }
            run_login(command, "aws login", &label)?;
            // Declining the profile switch in AWS CLI can also exit successfully.
            let verified = check_credentials(profile, settings)?;
            if !verified.status.success() {
                return Err(check_error(profile, &verified));
            }
            eprintln!("Console login completed for {label}.");
            Ok(())
        }
    }
}

/// Runs `aws sso login` for `target` (`--profile NAME` or `--sso-session NAME`).
pub(super) fn sso_login(
    mut command: Command,
    target: &[&str],
    label: &str,
    no_browser: bool,
    use_device_code: bool,
) -> io::Result<()> {
    command.args(["sso", "login"]).args(target);
    if no_browser {
        command.arg("--no-browser");
    }
    if use_device_code {
        command.arg("--use-device-code");
    }
    run_login(command, "aws sso login", label)?;
    eprintln!("SSO login completed for {label}.");
    Ok(())
}

fn run_login(mut command: Command, action: &str, label: &str) -> io::Result<()> {
    eprintln!("Logging in with AWS {label} via {action}...");
    // Preserve browser/device login interaction while keeping stdout safe to eval.
    let status = command
        .stdout(Stdio::from(io::stderr()))
        .status()
        .map_err(aws_error)?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "{action} failed for {label}: {status}"
        )));
    }
    Ok(())
}

// With no explicit argument, preserve ambient credentials: identity checks must
// describe the actual identity, including environment credentials that override profiles.
pub(super) fn identity_with_settings(
    explicit: Option<String>,
    settings: &Settings,
) -> io::Result<String> {
    let profile_name = explicit.clone().or_else(|| settings.profile.clone());
    if let Some(profile_name) = &profile_name {
        profile::validate_profile(profile_name)?;
    }
    let make_command = || {
        if let Some(profile_name) = &explicit {
            explicit_command(profile_name, settings)
        } else {
            let mut command = settings.command();
            if let Some(profile_name) = &profile_name {
                command.env("AWS_PROFILE", profile_name);
                command.env_remove("AWS_DEFAULT_PROFILE");
            }
            command
        }
    };
    let output = caller_identity(make_command())?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "AWS identity check failed: {}\n{}\nRun tora aws login for missing or expired credentials.",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    describe_identity(
        profile_name
            .as_deref()
            .unwrap_or("default (credential chain)"),
        &output,
        make_command,
        settings,
    )
}

pub(super) fn caller_identity(mut command: Command) -> io::Result<Output> {
    command
        .args([
            "sts",
            "get-caller-identity",
            "--query",
            "[Account,Arn,UserId]",
            "--output",
            "text",
            "--cli-connect-timeout",
            "5",
            "--cli-read-timeout",
            "10",
        ])
        .output()
        .map_err(aws_error)
}

/// Formats a successful `caller_identity` output as the status/identity report.
pub(super) fn describe_identity(
    profile: &str,
    output: &Output,
    make_command: impl Fn() -> Command,
    settings: &Settings,
) -> io::Result<String> {
    let text = String::from_utf8_lossy(&output.stdout);
    let fields: Vec<_> = text.trim().split('\t').collect();
    if fields.len() != 3 || fields.iter().any(|v| v.is_empty() || *v == "None") {
        return Err(io::Error::other("unexpected AWS identity response"));
    }
    let region = match &settings.region {
        Some(region) => region.clone(),
        None => {
            let output = make_command()
                .args(["configure", "get", "region"])
                .output()
                .map_err(aws_error)?;
            if output.status.success() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else if output.status.code() == Some(1) && output.stderr.is_empty() {
                "(not configured)".into()
            } else {
                return Err(io::Error::other(format!(
                    "AWS region check failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
        }
    };
    Ok(format!(
        "Profile: {profile}\nAccount: {}\nARN: {}\nUser ID: {}\nRegion: {region}\n",
        fields[0], fields[1], fields[2]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;

    #[cfg(unix)]
    fn output(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn authenticated_distinguishes_sso_expiry_from_unrelated_errors() {
        let check =
            |output: &Output| auth_state("dev", &Settings::default(), output, LoginMode::Existing);
        assert_eq!(check(&output(0, "", "")).unwrap(), AuthState::Valid);
        for expired in [
            "Error loading SSO Token: Token for dev does not exist",
            "An error occurred (ExpiredTokenException) when calling GetRoleCredentials",
            "An error occurred (InvalidGrantException) when calling CreateToken",
            "An error occurred (UnauthorizedException) when calling GetRoleCredentials",
        ] {
            assert!(
                check(&output(255, "", expired)).unwrap() == AuthState::NeedsSso,
                "{expired}"
            );
        }
        // Partial matches must not open a browser login loop.
        for unrelated in [
            "Error loading SSO Token: permission denied",
            "An error occurred (UnauthorizedException) when calling ListBuckets",
            "Could not connect to endpoint",
        ] {
            assert!(check(&output(255, "", unrelated)).is_err(), "{unrelated}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn describe_identity_rejects_malformed_sts_and_region_errors() {
        let settings = Settings {
            profile: Some("dev".into()),
            region: Some("ap-northeast-1".into()),
        };
        let unused = || Command::new("/nonexistent");
        for malformed in [
            "123456789012\tarn",
            "123456789012\t\tuser",
            "123456789012\tNone\tuser",
        ] {
            assert!(
                describe_identity("dev", &output(0, malformed, ""), unused, &settings).is_err(),
                "{malformed:?}"
            );
        }

        let no_region = Settings::default();
        let valid = output(0, "123456789012\tarn:aws:sts::1:role/a\tUSER1\n", "");
        // Exit code 1 with stderr is a real CLI error, not an unset region.
        let err = describe_identity(
            "dev",
            &valid,
            || {
                let mut cmd = Command::new("/bin/sh");
                cmd.args(["-c", "echo broken >&2; exit 1", "--"]);
                cmd
            },
            &no_region,
        );
        assert!(err.is_err());

        // Non-1 exit code even with empty stderr is also a CLI error.
        let err = describe_identity(
            "dev",
            &valid,
            || {
                let mut cmd = Command::new("/bin/sh");
                cmd.args(["-c", "exit 2", "--"]);
                cmd
            },
            &no_region,
        );
        assert!(err.is_err());
    }
}
