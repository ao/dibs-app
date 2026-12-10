//! Secrets taken out of a command and its output before either is written to `commands.db`.
//!
//! Safety rule 8. A shell history is where tokens end up by accident: `curl -H "Authorization:
//! Bearer …"`, `export GITHUB_TOKEN=…`, `aws configure get aws_secret_access_key`, a `cat .env`.
//! Atuin's `secrets_filter` and gitleaks' rules are the models; the patterns below are the
//! credentials those two agree on, plus the generic forms (a `--password` flag, a `*_TOKEN=`
//! assignment, credentials in a URL).
//!
//! **Redacted, not dropped.** Atuin skips a matching command entirely; Dibs keeps the run —
//! its exit status and the rest of its output are what the user came back for — with each secret
//! replaced by [`MARK`], and marks it [`Redacted::any`] so a re-run is refused rather than sent
//! with a placeholder where the token was (`store::RunRecord::redacted`).
//!
//! What is *not* stored at all lives elsewhere: stdin never is (`store.rs`), and ⌥S runs without a
//! record (`ShellRunRequest::record`).

use regex::{Captures, Regex};
use std::sync::OnceLock;

/// What a secret is replaced with.
pub const MARK: &str = "‹secret›";

/// What the whole output of a command that prints a secret is replaced with.
pub const MARK_OUTPUT: &str = "‹output not kept: this command prints a secret›";

/// Commands whose whole job is to print a credential — their output is not kept at all, whatever
/// shape the secret has (`prints_secret`). Matched as the start of a pipeline segment.
const PRINTS_SECRET: &[&str] = &[
    "gh auth token",
    "glab auth token",
    "gcloud auth print-access-token",
    "gcloud auth print-identity-token",
    "gcloud auth application-default print-access-token",
    "az account get-access-token",
    "aws configure get aws_secret_access_key",
    "aws configure get aws_session_token",
    "aws sts get-session-token",
    "aws ecr get-login-password",
    "aws codeartifact get-authorization-token",
    "heroku auth:token",
    "doctl auth token",
    "npm token",
    "op read",
    "op item get",
    "pass show",
    "gopass show",
    "bw get",
    "vault read",
    "vault kv get",
    "kubectl config view --raw",
    "kubectl get secret",
    "security find-generic-password",
    "security find-internet-password",
    "security dump-keychain",
];

/// Commands that print the whole environment when they are given nothing else.
const PRINTS_ENVIRONMENT: &[&str] = &["env", "printenv", "export", "export -p", "set", "declare -x", "declare -p", "typeset -x"];

/// Files whose contents are credentials.
const SECRET_FILES: &[&str] = &[
    ".aws/credentials",
    ".netrc",
    ".pgpass",
    ".npmrc",
    ".pypirc",
    ".docker/config.json",
    ".kube/config",
    ".git-credentials",
    ".env",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    ".ssh/id_",
    ".key",
];

/// Whether `command` is one whose output is a secret: a credential-printing command, a `cat` of a
/// credential file, or an `echo`/`printf`/`printenv` of a variable whose name says what it holds.
pub fn prints_secret(command: &str) -> bool {
    for segment in command.split(['|', ';', '&', '\n', '(', ')', '`']) {
        let mut words: Vec<&str> = segment.split_whitespace().collect();
        // Leading assignments and the wrappers that only change how the rest runs.
        while let Some(first) = words.first() {
            if matches!(*first, "sudo" | "doas" | "command" | "exec" | "time" | "nohup" | "builtin")
                || (first.contains('=') && !first.starts_with('-') && !first.starts_with('='))
            {
                words.remove(0);
            } else {
                break;
            }
        }
        let line = words.join(" ");
        if PRINTS_SECRET.iter().any(|p| line == *p || line.starts_with(&format!("{p} "))) || PRINTS_ENVIRONMENT.contains(&line.as_str()) {
            return true;
        }
        let first = words.first().copied().unwrap_or("");
        if matches!(first, "cat" | "bat" | "less" | "head" | "tail" | "base64" | "xxd")
            && words[1..].iter().any(|w| SECRET_FILES.iter().any(|f| w.ends_with(f) || w.contains(&format!("/{f}"))))
        {
            return true;
        }
        if matches!(first, "echo" | "printf" | "printenv") && words[1..].iter().any(|w| secret_name(w.trim_start_matches(['$', '{', '"']).trim_end_matches(['}', '"']))) {
            return true;
        }
    }
    false
}

/// A variable name that says it holds a secret: `GITHUB_TOKEN`, `DB_PASS`, `STRIPE_KEY`.
fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    !n.is_empty()
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "PASS", "PWD", "KEY", "CREDENTIAL", "CREDENTIALS", "COOKIE"]
            .iter()
            .any(|w| n == *w || n.ends_with(&format!("_{w}")) || n.contains(&format!("_{w}_")) || n.starts_with(&format!("{w}_")))
        && n != "PWD"
        && n != "OLDPWD"
}

/// Text with its secrets replaced, and how many there were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    pub count: usize,
}

impl Redacted {
    pub fn any(&self) -> bool {
        self.count > 0
    }
}

/// One rule: a pattern, and which capture group is the secret (0 for the whole match).
struct Rule {
    re: Regex,
    group: usize,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let rule = |pattern: &str, group: usize| Rule {
            re: Regex::new(pattern).expect("a secrets pattern does not compile"),
            group,
        };
        vec![
            // Private keys, whole blocks.
            rule(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----[\s\S]*?(?:-----END (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----|\z)", 0),
            // AWS.
            rule(r"\b((?:AKIA|ASIA|AGPA|AIDA|AROA|AIPA|ANPA|ANVA|APKA)[0-9A-Z]{16})\b", 1),
            rule(r"(?i)aws_?secret_?access_?key\W{0,4}([A-Za-z0-9/+=]{40})\b", 1),
            rule(r"(?i)aws_?session_?token\W{0,4}([A-Za-z0-9/+=]{100,})", 1),
            // GitHub, GitLab.
            rule(r"\b(gh[pousr]_[A-Za-z0-9]{36,255})\b", 1),
            rule(r"\b(github_pat_[A-Za-z0-9_]{22,255})\b", 1),
            rule(r"\b(glpat-[A-Za-z0-9_\-]{20,})\b", 1),
            // Slack.
            rule(r"\b(xox[abposr]-[A-Za-z0-9-]{10,})\b", 1),
            rule(r"(https://hooks\.slack\.com/services/[A-Za-z0-9/_\-]+)", 1),
            // Stripe.
            rule(r"\b((?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,})\b", 1),
            // Anthropic, OpenAI.
            rule(r"\b(sk-ant-[A-Za-z0-9_\-]{20,})", 1),
            rule(r"\b(sk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_\-]{20,})", 1),
            // Google API keys.
            rule(r"\b(AIza[0-9A-Za-z_\-]{35})\b", 1),
            // npm, PyPI, Hugging Face, DigitalOcean, SendGrid, Twilio.
            rule(r"\b(npm_[A-Za-z0-9]{36})\b", 1),
            rule(r"\b(pypi-[A-Za-z0-9_\-]{50,})", 1),
            rule(r"\b(hf_[A-Za-z0-9]{30,})\b", 1),
            rule(r"\b(dop_v1_[a-f0-9]{64})\b", 1),
            rule(r"\b(SG\.[A-Za-z0-9_\-]{16,}\.[A-Za-z0-9_\-]{16,})", 1),
            rule(r"\b(SK[0-9a-fA-F]{32})\b", 1),
            // JSON Web Tokens.
            rule(r"\b(eyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,})", 1),
            // Credentials in a URL: keep the user, hide the password.
            rule(r"\b[a-zA-Z][a-zA-Z0-9+.\-]*://[^/\s:@'\x22]+:([^/\s@'\x22]+)@", 1),
            // Authorization headers.
            rule(r"(?i)\bauthorization:\s*(?:bearer|basic|token|digest)\s+([A-Za-z0-9._~+/=\-]{6,})", 1),
            rule(r"(?i)\b(?:x-api-key|x-auth-token|api-key|private-token):\s*([^\s'\x22]{6,})", 1),
            // Password-like flags: `--password x`, `--token=x`, `-p` only for the tools that mean it.
            rule(r#"(?i)(?:^|\s)--?(?:password|passwd|pass|passphrase|token|secret|api-?key|access-?key|auth-?token|client-?secret)(?:=|\s+)('[^']*'|"[^"]*"|\S+)"#, 1),
            rule(r#"\b(?:sshpass|mysql|mysqldump|mariadb)\b[^\n|;&]*?\s-p(?:\s+)?('[^']*'|"[^"]*"|[^\s-]\S*)"#, 1),
            // Basic auth given as user:password: `curl -u me:hunter2`, `--user me:hunter2`.
            // Only after an HTTP client: `docker run -u 1000:1000` is a uid and a gid.
            rule(r#"\b(?:curl|wget|http|https|xh)\b[^\n|;&]*?\s(?:-u|--user|--proxy-user|-a|--auth)(?:=|\s+)['"]?[^\s:'"]+:([^\s'"]+)"#, 1),
            // Cookies, sent and set.
            rule(r#"(?i)\b(?:cookie|set-cookie):\s*([^\r\n'"]{6,})"#, 1),
            rule(r#"\bcurl\b[^\n|;&]*?\s(?:-b|--cookie)(?:=|\s+)('[^']*=[^']*'|"[^"]*=[^"]*"|\S*=\S+)"#, 1),
            // Request signatures and short-lived tokens in a URL: AWS SigV4, GCS, Azure SAS.
            rule(r#"(?i)[?&](?:x-amz-signature|x-amz-security-token|x-goog-signature|signature|sig)=([^&\s'"]+)"#, 1),
            rule(r#"(?i)\b(?:sharedaccesssignature|accountkey|sharedaccesskey)=([^;\s'"]+)"#, 1),
            // kubeconfig: client keys and tokens.
            rule(r#"(?i)\b(?:client-key-data|client-certificate-data|token|id-token|refresh-token|access-token):\s*['"]?([A-Za-z0-9._~+/=\-]{16,})"#, 1),
            // OAuth and API token prefixes the generic rules miss.
            rule(r"\b(ya29\.[A-Za-z0-9_\-]{20,})", 1),
            rule(r"\b(EAA[A-Za-z0-9]{30,})\b", 1),
            rule(r"\b(sh(?:pat|pss|pca|ppa)_[a-fA-F0-9]{32})\b", 1),
            rule(r"\b(sq0(?:atp|csp)-[A-Za-z0-9_\-]{20,})", 1),
            rule(r"\b(PMAK-[A-Za-z0-9\-]{30,})", 1),
            rule(r"\b(ATATT[A-Za-z0-9_\-=]{30,})", 1),
            rule(r"\b(xoxe(?:\.xox[bp])?-[A-Za-z0-9\-]{20,})", 1),
            // A bare bearer token: long enough that `bearer authentication` in prose stays.
            rule(r"(?i)\bbearer\s+([A-Za-z0-9._~+/=\-]{20,})", 1),
            // `*_PASS`, `*_PWD`, `*_KEY`: names that say what they hold, beyond the generic rules.
            rule(r#"\b[A-Z0-9_]*_(?:PASS|PWD|KEY)\s*[=:]\s*('[^']+'|"[^"]+"|[^\s'"]+)"#, 1),
            // `NAME=value` where the name says what it is. A password or secret of any length; a
            // token or key only when it is long enough to be one, so `MAX_TOKENS=4096` stays.
            rule(r#"(?i)\b[A-Z0-9_]*(?:PASSWORD|PASSWD|PASSPHRASE|SECRET)[A-Z0-9_]*\s*[=:]\s*('[^']+'|"[^"]+"|[^\s'"]+)"#, 1),
            // Not `AUTH`: it would read `Authorization: Bearer` as a name and a value.
            rule(r#"(?i)\b[A-Z0-9_]*(?:TOKEN|API_?KEY|ACCESS_?KEY|PRIVATE_?KEY|CREDENTIALS?)[A-Z0-9_]*\s*[=:]\s*('[^']{8,}'|"[^"]{8,}"|[A-Za-z0-9_./+=\-]*[A-Za-z][A-Za-z0-9_./+=\-]*)"#, 1),
            // The same names as JSON keys, in output: `"api_key": "…"`.
            rule(r#"(?i)"[A-Za-z0-9_\-]*(?:password|passwd|secret|token|api_?key|access_?key|private_?key)[A-Za-z0-9_\-]*"\s*:\s*"([^"]{4,})""#, 1),
        ]
    })
}

/// `text` with every secret replaced by [`MARK`].
pub fn redact(text: &str) -> Redacted {
    let mut out = text.to_owned();
    let mut count = 0;
    for rule in rules() {
        let replaced = rule.re.replace_all(&out, |caps: &Captures| {
            let whole = caps.get(0).map_or("", |m| m.as_str());
            let Some(secret) = caps.get(rule.group) else {
                return whole.to_owned();
            };
            // Already redacted by an earlier rule, or too short to be a credential (the generic
            // `TOKEN=` rule's character class can match a lone `x`).
            if secret.as_str().contains(MARK) || secret.as_str().trim_matches(['\'', '"']).len() < 4 {
                return whole.to_owned();
            }
            count += 1;
            let start = secret.start() - caps.get(0).map_or(0, |m| m.start());
            let end = start + secret.as_str().len();
            format!("{}{MARK}{}", &whole[..start], &whole[end..])
        });
        if let std::borrow::Cow::Owned(next) = replaced {
            out = next;
        }
    }
    Redacted { text: out, count }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text that must come through unchanged: a filter that redacts `MAX_TOKENS=4096` marks every
    /// such command un-re-runnable, and one that redacts `git log` output makes the history
    /// useless.
    static NEVER_REDACTED: &[&str] = &[
        "git commit -m 'update token parsing'",
        "export PATH=/opt/homebrew/bin:$PATH",
        "MAX_TOKENS=4096 npm test",
        "echo $HOME",
        "ls -la ~/.ssh",
        "grep -r password src/",
        "curl https://example.test/api/v1/users",
        "git clone https://github.com/owner/repo.git",
        "ssh user@host",
        "mkdir -p a/b",
        "docker run -p 8080:80 nginx",
        "psql -h localhost -p 5432 mydb",
        "AUTH=1 make",
        "TOKEN_LIMIT=12",
        "the password policy changed",
        "sk-short",
        "eyJhbGciOi is a prefix",
        "https://example.test/path?q=1",
        "postgres://localhost/db",
        "commit 4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "docker run -u 1000:1000 alpine id",
        "git checkout -b feature/cookies",
        "use bearer authentication for the api",
        "max_tokens: 4096",
        "https://example.test/search?q=signature&page=2",
        "echo $SSH_AUTH_SOCK",
    ];

    /// `(text, secret that must not survive)`.
    static ALWAYS_REDACTED: &[(&str, &str)] = &[
        ("export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE", "AKIAIOSFODNN7EXAMPLE"),
        ("aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        ("GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789 gh pr list", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        ("git clone https://ghp_abcdefghijklmnopqrstuvwxyz0123456789@github.com/x/y", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        ("github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz", "github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz"),
        ("glpat-abcdefghij0123456789", "glpat-abcdefghij0123456789"),
        ("SLACK=xoxb-123456789012-abcdefghijkl", "xoxb-123456789012-abcdefghijkl"),
        ("curl -X POST https://hooks.slack.com/services/T000/B000/XXXXXXXX", "hooks.slack.com/services/T000"),
        ("stripe sk_live_abcdefghijklmnop1234", "sk_live_abcdefghijklmnop1234"),
        ("ANTHROPIC_API_KEY=sk-ant-api03-abcdefghijklmnopqrstuvwxyz", "sk-ant-api03-abcdefghijklmnopqrstuvwxyz"),
        ("OPENAI_API_KEY=sk-proj-abcdefghijklmnopqrstuvwxyz012345", "sk-proj-abcdefghijklmnopqrstuvwxyz012345"),
        ("key=AIzaSyA-abcdefghijklmnopqrstuvwxyz01234", "AIzaSyA-abcdefghijklmnopqrstuvwxyz01234"),
        ("npm_abcdefghijklmnopqrstuvwxyz0123456789", "npm_abcdefghijklmnopqrstuvwxyz0123456789"),
        ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U", "dozjgNryP4J3jVmNHl0w5N"),
        ("-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----", "b3BlbnNzaC1rZXktdjEAAAAA"),
        ("psql postgres://admin:hunter2secret@db.internal/prod", "hunter2secret"),
        ("curl -H 'Authorization: Bearer abc.def.ghi123456' https://x.test", "abc.def.ghi123456"),
        ("curl -H \"x-api-key: 0123456789abcdef\" https://x.test", "0123456789abcdef"),
        ("mysql -u root -pS3cretPass db", "S3cretPass"),
        ("sshpass -p 'hunter22' ssh host", "hunter22"),
        ("tool --password hunter22 --verbose", "hunter22"),
        ("tool --token=abcdef123456", "abcdef123456"),
        ("export DB_PASSWORD=hunter2", "hunter2"),
        ("MY_SECRET='a b c d'", "a b c d"),
        ("export API_KEY=0123456789abcdef", "0123456789abcdef"),
        ("hf_abcdefghijklmnopqrstuvwxyz0123456789", "hf_abcdefghijklmnopqrstuvwxyz0123456789"),
        ("curl -u admin:hunter2pass https://x.test", "hunter2pass"),
        ("curl --user me:s3cr3tvalue https://x.test", "s3cr3tvalue"),
        ("Cookie: session=abc123def456; theme=dark", "abc123def456"),
        ("set-cookie: sid=0123456789abcdef; Path=/", "0123456789abcdef"),
        ("curl -b 'session=abcdef123456' https://x.test", "abcdef123456"),
        ("https://b.s3.amazonaws.com/k?X-Amz-Credential=AKIDEXAMPLE&X-Amz-Signature=abcdef0123456789", "abcdef0123456789"),
        ("https://acct.blob.core.windows.net/c/f?sv=2022-11-02&sig=AbCdEf0123%2B456&se=2026", "AbCdEf0123%2B456"),
        ("DefaultEndpointsProtocol=https;AccountName=a;AccountKey=Zm9vYmFyYmF6cXV4MTIzNDU2;EndpointSuffix=x", "Zm9vYmFyYmF6cXV4MTIzNDU2"),
        ("    client-key-data: LS0tLS1CRUdJTiBSU0EgUFJJVkFURSBLRVktLS0tLQo=", "LS0tLS1CRUdJTiBSU0EgUFJJVkFURSBLRVktLS0tLQo="),
        ("ya29.a0AfH6SMBabcdefghijklmnopqrstuvwxyz", "ya29.a0AfH6SMBabcdefghijklmnopqrstuvwxyz"),
        ("token=EAACEdEose0cBAabcdefghijklmnopqrstuvwxyz0123", "EAACEdEose0cBAabcdefghijklmnopqrstuvwxyz0123"),
        ("export DB_PASS=correcthorse", "correcthorse"),
        ("STRIPE_KEY=rk_notlive_value_long", "rk_notlive_value_long"),
        ("MYSQL_PWD=hunter2", "hunter2"),
        ("token_type=bearer Bearer abcdefghijklmnop0123456789", "abcdefghijklmnop0123456789"),
        ("users:\n- name: me\n  user:\n    token: abcdefghijklmnop0123456789", "abcdefghijklmnop0123456789"),
        ("xh -a me:hunter2pass example.test", "hunter2pass"),
        ("shpat_0123456789abcdef0123456789abcdef", "shpat_0123456789abcdef0123456789abcdef"),
    ];

    #[test]
    fn ordinary_commands_and_output_come_through_unchanged() {
        for text in NEVER_REDACTED {
            let out = redact(text);
            assert_eq!(out.text, *text, "{text:?} was redacted");
            assert!(!out.any());
        }
    }

    #[test]
    fn every_known_secret_shape_is_replaced_and_counted() {
        for (text, secret) in ALWAYS_REDACTED {
            let out = redact(text);
            assert!(!out.text.contains(secret), "{text:?} kept {secret:?}: {}", out.text);
            assert!(out.text.contains(MARK), "{text:?}: {}", out.text);
            assert!(out.any());
        }
    }

    #[test]
    fn the_text_around_a_secret_is_kept_so_the_history_still_reads() {
        let out = redact("curl -H 'Authorization: Bearer abcdef123456' https://api.x.test/v1");
        assert!(out.text.starts_with("curl -H 'Authorization: Bearer "), "{}", out.text);
        assert!(out.text.ends_with("' https://api.x.test/v1"), "{}", out.text);
        let url = redact("git clone https://me:hunter2pass@git.x.test/repo");
        assert_eq!(url.text, format!("git clone https://me:{MARK}@git.x.test/repo"));
    }

    #[test]
    fn a_secret_matched_by_two_rules_is_counted_once() {
        let out = redact("GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789");
        assert_eq!(out.count, 1, "{}", out.text);
    }

    #[test]
    fn redaction_is_idempotent() {
        for (text, _) in ALWAYS_REDACTED {
            let once = redact(text).text;
            assert_eq!(redact(&once).text, once, "{text:?}");
        }
    }

    #[test]
    fn a_command_that_prints_a_secret_is_known_by_its_shape() {
        for command in [
            "gh auth token",
            "aws configure get aws_secret_access_key --profile work",
            "security find-generic-password -wa Chrome",
            "cat ~/.aws/credentials",
            "cat .env",
            "echo $GITHUB_TOKEN",
            "printenv DB_PASS",
            "printenv",
            "kubectl get secret db -o yaml",
            "op read op://vault/item/password",
            "sudo cat /etc/app/server.key",
            "AWS_PROFILE=work aws configure get aws_session_token",
            "env",
            "ls && env",
        ] {
            assert!(prints_secret(command), "{command}");
        }
        for command in [
            "gh pr list",
            "cat README.md",
            "echo $HOME",
            "echo $PWD",
            "echo $SSH_AUTH_SOCK",
            "aws s3 ls",
            "kubectl get pods",
            "env FOO=1 make",
            "export PATH=/bin:$PATH",
            "set -euo pipefail",
        ] {
            assert!(!prints_secret(command), "{command}");
        }
    }

    #[test]
    fn the_corpora_are_corpora() {
        assert!(NEVER_REDACTED.len() >= 20);
        assert!(ALWAYS_REDACTED.len() >= 25);
    }
}
