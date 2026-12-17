"""Exercise dialoguer with a real PTY, a fake AWS CLI and real or stubbed child shells."""
import errno
import os
from pathlib import Path
import pty
import select
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / "target/debug/tora"


class AwsTerminalTests(unittest.TestCase):
    def setUp(self):
        if not BINARY.exists():
            self.skipTest("cargo build is required")

    def run_terminal(self, keys, valid=False):
        cache = ROOT / ".cache"
        cache.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cache) as directory:
            root = Path(directory)
            aws = root / "aws"
            aws.write_text("""#!/bin/sh
if [ "$1" = configure ]; then
  printf 'default\\ndev\\n'
elif [ "$1" = sts ]; then
  if [ "$CHECK_VALID" = yes ]; then exit 0; fi
  printf 'Error loading SSO Token: Token for session does not exist\\n' >&2
  exit 1
else
  printf 'LOGIN:%s\\n' "$AWS_PROFILE"
fi
""")
            aws.chmod(0o755)
            shell = root / "shell"
            shell.write_text('#!/bin/sh\nprintf "AUTHENTICATED-SHELL:%s\\n" "$AWS_PROFILE"\n')
            shell.chmod(0o755)
            env = dict(os.environ, PATH=str(root), SHELL=str(shell), TERM="xterm-256color",
                       CHECK_VALID="yes" if valid else "no", TORA_HOME=str(root / "tora"))
            env.pop("AWS_PROFILE", None)
            env.pop("AWS_DEFAULT_PROFILE", None)
            steps = [(b"Type a custom profile", keys)] if isinstance(keys, bytes) else keys
            return self.run_dialog(root, env, ["sso"], steps)

    def run_dialog(self, root, env, args, steps):
        master, slave = pty.openpty()
        try:
            process = subprocess.Popen([BINARY, "aws", *args], env=env, cwd=root,
                                       stdin=slave, stdout=slave, stderr=slave)
            os.close(slave)
            slave = None
            output = bytearray()
            step = 0
            deadline = time.monotonic() + 10
            try:
                while time.monotonic() < deadline:
                    if select.select([master], [], [], 0.1)[0]:
                        try:
                            data = os.read(master, 8192)
                        except OSError as error:
                            if error.errno == errno.EIO:
                                break
                            raise
                        if not data:
                            break
                        output.extend(data)
                        if step < len(steps) and steps[step][0] in output:
                            os.write(master, steps[step][1])
                            step += 1
                    if process.poll() is not None and not select.select([master], [], [], 0)[0]:
                        break
                self.assertEqual(step, len(steps), output.decode(errors="replace"))
                result = process.wait(timeout=2)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()
            return result, output.decode(errors="replace")
        finally:
            os.close(master)
            if slave is not None:
                os.close(slave)

    def test_arrow_selection_opens_authenticated_shell(self):
        status, output = self.run_terminal(b"\x1b[B\r")
        self.assertEqual(status, 0, output)
        self.assertIn("LOGIN:dev", output)
        self.assertIn("AUTHENTICATED-SHELL:dev", output)

    def test_valid_credentials_skip_login_after_selection(self):
        status, output = self.run_terminal(b"\x1b[B\r", valid=True)
        self.assertEqual(status, 0, output)
        self.assertNotIn("LOGIN:", output)
        self.assertIn("AUTHENTICATED-SHELL:dev", output)

    def test_cancel_does_not_login_or_start_shell(self):
        status, output = self.run_terminal(b"q")
        self.assertNotEqual(status, 0, output)
        self.assertNotIn("LOGIN:", output)
        self.assertNotIn("AUTHENTICATED-SHELL:", output)

    def test_search_filters_profiles(self):
        status, output = self.run_terminal([
            (b"Type a custom profile", b"\x1b[B\x1b[B\x1b[B\r"),
            (b"Search profile name", b"DEV\r"),
            (b"DEV", b"\r"),
        ])
        self.assertEqual(status, 0, output)
        self.assertIn("LOGIN:dev", output)
        self.assertIn("AUTHENTICATED-SHELL:dev", output)

    def test_search_without_matches_can_cancel(self):
        status, output = self.run_terminal([
            (b"Type a custom profile", b"\x1b[B\x1b[B\x1b[B\r"),
            (b"Search profile name", b"missing\r"),
            (b"No matching profiles", b"q"),
        ])
        self.assertNotEqual(status, 0, output)
        self.assertNotIn("LOGIN:", output)
        self.assertNotIn("AUTHENTICATED-SHELL:", output)

    def console_dialog(self, approve):
        # Only the AWS boundary is simulated; exercise the menu, interactive
        # authorization, Bash startup, and a second invocation of the real binary.
        cache = ROOT / ".cache"
        cache.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cache) as directory:
            root = Path(directory)
            aws = root / "aws"
            aws.write_text(r"""#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$HOME/calls"
case "$*" in
    'configure list-profiles') echo work; exit 0 ;;
esac
[ "$AWS_PROFILE" = personal ] && [ "$AWS_REGION" = ap-northeast-1 ] || exit 7
[ -z "${AWS_ACCESS_KEY_ID-}${AWS_SECRET_ACCESS_KEY-}${AWS_SESSION_TOKEN-}${AWS_DEFAULT_PROFILE-}" ] || exit 8
case "$*" in
    'sts get-caller-identity '*)
        if [ ! -f "$HOME/approved" ]; then
            echo 'aws: [ERROR]: The config profile (personal) could not be found' >&2
            exit 255
        fi
        printf '123456789012\tarn:aws:iam::123456789012:user/personal\tUSER1\n' ;;
    'login --profile personal --region ap-northeast-1 --remote')
        printf 'Confirm login [y/n]: '
        read -r answer
        [ "$answer" = y ] || exit 3
        : > "$HOME/approved" ;;
    '--profile personal configure get login_session') echo console-session ;;
    '--profile personal configure get sso_session'|'--profile personal configure get sso_start_url') exit 1 ;;
    *) echo "unexpected aws command: $*" >&2; exit 9 ;;
esac
""")
            aws.chmod(0o755)
            (root / ".bashrc").write_text("PS1='READY> '\n")
            env = dict(HOME=directory, TMPDIR=directory, TORA_HOME=str(root / "state"),
                       SHELL="/bin/bash", TERM="xterm-256color",
                       PATH=f"{root}:{BINARY.parent}:/bin:/usr/bin",
                       AWS_PROFILE="work", AWS_DEFAULT_PROFILE="work",
                       AWS_ACCESS_KEY_ID="old", AWS_SECRET_ACCESS_KEY="old",
                       AWS_SESSION_TOKEN="old", AWS_REGION="us-east-1")
            steps = [
                (b"Type a custom profile", b"\x1b[B\r"),
                (b"AWS profile name", b"personal\r"),
                (b"Confirm login [y/n]", b"y\r" if approve else b"n\r"),
            ]
            if approve:
                steps += [
                    (b"READY> ", b'printf "SESSION %s %s %s\\n" "$AWS_PROFILE" "$AWS_DEFAULT_REGION" "${AWS_ACCESS_KEY_ID-unset}"\ntora aws status\n'),
                    (b"Profile type: AWS console login", b"exit 17\n"),
                ]
            result, output = self.run_dialog(
                root, env, ["login", "-s", "-r", "ap-northeast-1", "--remote"], steps)
            calls = (root / "calls").read_text().splitlines()
            history = root / "state/aws-profile-history"
            self.assertEqual(calls[:3], [
                "configure list-profiles",
                "sts get-caller-identity --profile personal",
                "login --profile personal --region ap-northeast-1 --remote",
            ], output)
            if approve:
                self.assertEqual(result, 17, output)
                self.assertEqual(calls[3], "sts get-caller-identity --profile personal")
                self.assertEqual(history.read_text(), "personal\n")
            else:
                self.assertEqual(result, 1, output)
                self.assertEqual(len(calls), 3, output)
                self.assertFalse(history.exists())
            return output

    def test_console_login_opens_real_bash_and_status_reuses_the_profile(self):
        output = self.console_dialog(approve=True)
        self.assertIn("[aws:personal]", output)
        self.assertIn("SESSION personal ap-northeast-1 unset", output)
        self.assertIn("ARN: arn:aws:iam::123456789012:user/personal", output)

    def test_declined_console_login_never_opens_bash(self):
        output = self.console_dialog(approve=False)
        self.assertIn("aws login failed", output)
        self.assertNotIn("READY>", output)
        self.assertNotIn("Opening shell", output)
