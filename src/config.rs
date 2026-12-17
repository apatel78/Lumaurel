//! Every setting the app reads from the environment, in one place.
//! Locally they come from `.env` (loaded in main.rs); on AWS Lambda from Parameter Store (deploy/deploy.sh).

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;

#[derive(Clone)]
pub struct Config {
    /// The address you open the app at, without a trailing slash. Also the passkey origin.
    pub app_url: String,
    pub tz: Tz,
    /// 64+ random bytes (hex) that sign cookies and derive the other keys.
    pub secret_key_base: String,
    pub setup_token: Option<String>,
    pub sync_secret: Option<String>,
    /// 32 bytes, base64. Encrypts SimpleFIN and Plaid credentials.
    pub encryption_key: Option<String>,
    pub plaid_client_id: Option<String>,
    pub plaid_secret: Option<String>,
    pub plaid_env: String,
    pub plaid_redirect_uri: Option<String>,
    /// Local development only: DEV_AUTH_BYPASS=1 opens every page without a passkey.
    /// `check` refuses it in production or on any address other than localhost.
    pub dev_auth_bypass: bool,
    /// EXPECTED_INSTITUTIONS: the institutions you use, so Coverage can show any that haven't come through.
    pub institutions: Vec<ExpectedInstitution>,
}

/// One institution you expect to link, and what it should provide.
#[derive(Clone, Debug)]
pub struct ExpectedInstitution {
    pub name: String,
    /// Matched case-insensitively against each account's institution and name.
    pub pattern: regex::Regex,
    pub purpose: String,
    pub likely_source: String,
}

/// Reads EXPECTED_INSTITUTIONS: entries separated by `;`, each `Name | match | what it provides | usual source`.
/// Only the name is required. `match` is a comma-separated list of patterns (any one matching is enough);
/// without it the name itself is matched (spaces optional).
pub fn parse_institutions(s: &str) -> Result<Vec<ExpectedInstitution>, String> {
    let mut out = vec![];
    for entry in s.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let mut f = entry.split('|').map(str::trim);
        let name = f.next().unwrap_or_default().to_string();
        if name.is_empty() {
            return Err(format!("EXPECTED_INSTITUTIONS: \"{entry}\" has no name before the first |"));
        }
        let pattern = match f.next().filter(|p| !p.is_empty()) {
            Some(p) => p.split(',').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("|"),
            None => regex::escape(&name).replace(' ', " ?"),
        };
        let pattern = regex::Regex::new(&format!("(?i){pattern}"))
            .map_err(|_| format!("EXPECTED_INSTITUTIONS: the pattern \"{pattern}\" for {name} is not a valid regular expression"))?;
        let purpose = f.next().unwrap_or_default().to_string();
        let likely_source = f.next().unwrap_or_default().to_string();
        out.push(ExpectedInstitution { name, pattern, purpose, likely_source });
    }
    Ok(out)
}

/// Prints settings without their secret values, so a stray `{:?}` can't leak them.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |o: &Option<String>| if o.is_some() { "<set>" } else { "<unset>" };
        f.debug_struct("Config")
            .field("app_url", &self.app_url)
            .field("tz", &self.tz)
            .field("secret_key_base", &"<redacted>")
            .field("setup_token", &set(&self.setup_token))
            .field("sync_secret", &set(&self.sync_secret))
            .field("encryption_key", &set(&self.encryption_key))
            .field("plaid_client_id", &set(&self.plaid_client_id))
            .field("plaid_secret", &set(&self.plaid_secret))
            .field("plaid_env", &self.plaid_env)
            .field("plaid_redirect_uri", &self.plaid_redirect_uri)
            .field("dev_auth_bypass", &self.dev_auth_bypass)
            .field("institutions", &self.institutions.len())
            .finish()
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let app_url = env("APP_URL").unwrap_or_else(|| "http://localhost:3000".into()).trim_end_matches('/').to_string();
        let tz_name = env("APP_TIMEZONE").unwrap_or_else(|| "America/New_York".into());
        let tz: Tz = tz_name.parse().map_err(|_| format!("APP_TIMEZONE \"{tz_name}\" is not a time zone name like America/New_York"))?;
        let cfg = Config {
            app_url,
            tz,
            secret_key_base: env("SECRET_KEY_BASE").unwrap_or_default(),
            setup_token: env("SETUP_TOKEN"),
            sync_secret: env("SYNC_SECRET"),
            encryption_key: env("ENCRYPTION_KEY"),
            plaid_client_id: env("PLAID_CLIENT_ID"),
            plaid_secret: env("PLAID_SECRET"),
            plaid_env: env("PLAID_ENV").unwrap_or_else(|| "sandbox".into()),
            plaid_redirect_uri: env("PLAID_REDIRECT_URI"),
            dev_auth_bypass: env("DEV_AUTH_BYPASS").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
            institutions: parse_institutions(&env("EXPECTED_INSTITUTIONS").unwrap_or_default())?,
        };
        Ok(cfg)
    }

    /// Refuses to start with settings that would make sign-in or stored credentials unsafe.
    pub fn check(&self, production: bool) -> Result<(), String> {
        let mut missing = vec![];
        if self.secret_key_base.len() < 32 {
            missing.push("SECRET_KEY_BASE");
        }
        if production && self.encryption_key.is_none() {
            missing.push("ENCRYPTION_KEY");
        }
        if !missing.is_empty() {
            return Err(format!("Missing settings: {} (see .env.example)", missing.join(", ")));
        }
        if production && !self.secure_cookies() {
            return Err("APP_URL must start with https:// in production".into());
        }
        let url = url::Url::parse(&self.app_url).map_err(|_| format!("APP_URL \"{}\" is not a URL", self.app_url))?;
        if self.dev_auth_bypass {
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            if production || !local {
                return Err("DEV_AUTH_BYPASS turns off sign-in and is only allowed for local development (APP_URL on localhost, not production). Remove it.".into());
            }
        }
        if production {
            // Short secrets could be guessed despite rate limiting.
            for (name, v) in [("SETUP_TOKEN", &self.setup_token), ("SYNC_SECRET", &self.sync_secret)] {
                if v.as_ref().is_some_and(|v| v.len() < 32) {
                    return Err(format!("{name} is too short: use at least 32 random characters (see .env.example)"));
                }
            }
        }
        Ok(())
    }

    /// A configuration for tests.
    pub fn for_tests() -> Self {
        Config {
            app_url: "http://localhost:3000".into(),
            tz: chrono_tz::America::New_York,
            secret_key_base: "test-secret-key-base-0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            setup_token: Some("test-setup-token-0123456789".into()),
            sync_secret: Some("test-sync-secret-0123456789abcdef".into()),
            encryption_key: Some("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=".into()),
            plaid_client_id: None,
            plaid_secret: None,
            plaid_env: "sandbox".into(),
            plaid_redirect_uri: None,
            dev_auth_bypass: false,
            // Matches some of the demo bank's institutions, plus one that never links.
            institutions: parse_institutions(
                "Chase | chase | Checking and paychecks | SimpleFIN; Marcus | | Savings balance; \
                 Discover | discover | Credit card spending | SimpleFIN or Plaid; \
                 Student loans | nelnet, student loan | Student loan balance | SimpleFIN",
            )
            .unwrap(),
        }
    }

    pub fn origin(&self) -> &str {
        &self.app_url
    }

    pub fn rp_id(&self) -> String {
        url::Url::parse(&self.app_url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_else(|| "localhost".into())
    }

    pub fn secure_cookies(&self) -> bool {
        self.app_url.starts_with("https://")
    }

    pub fn plaid_configured(&self) -> bool {
        self.plaid_client_id.is_some() && self.plaid_secret.is_some()
    }

    pub fn today(&self) -> NaiveDate {
        Utc::now().with_timezone(&self.tz).date_naive()
    }

    pub fn local_date(&self, t: DateTime<Utc>) -> NaiveDate {
        t.with_timezone(&self.tz).date_naive()
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, parse_institutions};

    #[test]
    fn expected_institutions_are_read_from_one_line() {
        let list = parse_institutions(" Capital One ; Big Card Co | big ?card, bcc | Card spending | Plaid ;; ").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Capital One");
        assert!(list[0].pattern.is_match("CAPITALONE savings"), "without a pattern the name matches, spaces optional");
        assert!(list[1].pattern.is_match("BigCard Co"));
        assert!(list[1].pattern.is_match("BCC rewards"), "any pattern in the comma list matches");
        assert_eq!((list[1].purpose.as_str(), list[1].likely_source.as_str()), ("Card spending", "Plaid"));
        assert!(parse_institutions("").unwrap().is_empty());
        assert!(parse_institutions("| nope").is_err(), "a name is required");
        assert!(parse_institutions("Bad | (unclosed").is_err(), "a broken pattern stops startup with a message");
    }

    #[test]
    fn sign_in_bypass_is_refused_outside_local_development() {
        let mut c = Config::for_tests();
        c.dev_auth_bypass = true;
        assert!(c.check(false).is_ok(), "allowed on localhost in development");
        assert!(c.check(true).is_err(), "never in production");
        c.app_url = "https://lumaurel.example.com".into();
        assert!(c.check(false).is_err(), "never on a real address");
    }

    #[test]
    fn production_needs_long_secrets() {
        let mut c = Config::for_tests();
        c.app_url = "https://lumaurel.example.com".into();
        c.setup_token = None;
        c.sync_secret = Some("short".into());
        assert!(c.check(true).unwrap_err().contains("SYNC_SECRET"));
    }
}
