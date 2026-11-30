//! Saved accounts: `~/.config/xx-kaori/accounts.json` (dir 0700, file 0600, atomic writes).
//!
//! Every successful login stores the token, display name, username, user ID and status;
//! while you use an account XX Kaori also remembers the last server and channel you had
//! open, so switching back lands exactly where you left off.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub user_id: String,
    pub username: String,
    #[serde(default)]
    pub display: String,
    #[serde(default = "zero")]
    pub discriminator: String,
    pub token: String,
    #[serde(default = "online")]
    pub status: String,
    #[serde(default)]
    pub last_guild: Option<String>,
    #[serde(default)]
    pub last_channel: Option<String>,
    #[serde(default)]
    pub saved_at: String,
}

fn zero() -> String {
    "0".into()
}
fn online() -> String {
    "online".into()
}

impl Account {
    pub fn handle(&self) -> String {
        if !self.discriminator.is_empty() && self.discriminator != "0" && self.discriminator != "0000" {
            format!("{}#{}", self.username, self.discriminator)
        } else {
            format!("@{}", self.username)
        }
    }
    pub fn initials(&self) -> String {
        let name = if self.display.is_empty() { &self.username } else { &self.display };
        let parts: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '_').filter(|p| !p.is_empty()).collect();
        let s: String = parts.iter().take(2).filter_map(|p| p.chars().next()).collect();
        if s.is_empty() { self.username.chars().take(2).collect::<String>().to_uppercase() } else { s.to_uppercase() }
    }
    pub fn masked_token(&self) -> String {
        mask_token(&self.token)
    }
}

pub fn mask_token(t: &str) -> String {
    let chars: Vec<char> = t.chars().collect();
    if chars.len() <= 12 {
        return "...".into();
    }
    format!("{}...{}", chars[..4].iter().collect::<String>(), chars[chars.len() - 4..].iter().collect::<String>())
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileFormat {
    version: u32,
    active: Option<String>,
    accounts: Vec<Account>,
}

/// Write a file readable only by you (0600), atomically, creating the parent dir with 0700.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let tmp = parent.join(format!(".{}.tmp-{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("x"), std::process::id()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[derive(Debug)]
pub struct AccountStore {
    pub path: Option<PathBuf>,
    pub accounts: Vec<Account>,
    pub active: Option<String>,
    pub error: Option<String>,
}

impl AccountStore {
    /// `None` = memory only (tests, `--demo`).
    pub fn open(path: Option<PathBuf>) -> Self {
        let mut s = Self { path, accounts: vec![], active: None, error: None };
        if let Some(p) = s.path.clone()
            && p.exists() {
                match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| {
                    serde_json::from_str::<FileFormat>(&t).map_err(|e| e.to_string())
                }) {
                    Ok(f) => {
                        s.accounts = f.accounts.into_iter().filter(|a| !a.token.is_empty()).collect();
                        s.active = f.active;
                    }
                    Err(e) => s.error = Some(format!("accounts file unreadable ({e}) - please log in again")),
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if let Ok(m) = std::fs::metadata(&p)
                        && m.permissions().mode() & 0o077 != 0 {
                            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
                        }
                }
            }
        s
    }

    /// One-time import from the old Python version (`~/.local/share/xx-kaori/session.json`).
    /// Tokens that were stored in the OS keyring can't be read here - those accounts just
    /// need one more login. Returns how many accounts were imported.
    pub fn import_legacy(&mut self, legacy: &Path) -> usize {
        if !self.accounts.is_empty() || !legacy.is_file() {
            return 0;
        }
        let Ok(v) = std::fs::read_to_string(legacy).map_err(|_| ()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).map_err(|_| ())) else {
            return 0;
        };
        let mut n = 0;
        for a in v.get("accounts").and_then(|a| a.as_array()).into_iter().flatten() {
            let get = |k: &str| a.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
            let (id, token) = (get("user_id"), get("token"));
            if id.is_empty() || token.is_empty() {
                continue;
            }
            let disc = { let d = get("discriminator"); if d.is_empty() { "0".to_string() } else { d } };
            self.accounts.push(Account {
                user_id: id, username: get("username"), display: get("display"), discriminator: disc, token,
                status: "online".into(), last_guild: None, last_channel: None, saved_at: get("saved_at"),
            });
            n += 1;
        }
        if n > 0 {
            self.active = v.get("active").and_then(|x| x.as_str()).map(String::from).filter(|id| self.accounts.iter().any(|a| &a.user_id == id));
            self.save();
        }
        n
    }

    pub fn save(&mut self) {
        let Some(path) = self.path.clone() else { return };
        let data = FileFormat { version: 1, active: self.active.clone(), accounts: self.accounts.clone() };
        match serde_json::to_vec_pretty(&data) {
            Ok(bytes) => {
                if let Err(e) = write_private(&path, &bytes) {
                    self.error = Some(format!("cannot save {}: {e}", path.display()));
                }
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn current(&self) -> Option<&Account> {
        let id = self.active.as_ref()?;
        self.accounts.iter().find(|a| &a.user_id == id)
    }

    /// Save (or refresh) an account after a successful login and make it active.
    pub fn remember(&mut self, user_id: &str, username: &str, display: &str, discriminator: &str, token: &str) -> Account {
        let prev = self.accounts.iter().find(|a| a.user_id == user_id).cloned();
        let acc = Account {
            user_id: user_id.into(),
            username: username.into(),
            display: display.into(),
            discriminator: discriminator.into(),
            token: token.into(),
            status: prev.as_ref().map(|p| p.status.clone()).unwrap_or_else(online),
            last_guild: prev.as_ref().and_then(|p| p.last_guild.clone()),
            last_channel: prev.as_ref().and_then(|p| p.last_channel.clone()),
            saved_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        };
        self.accounts.retain(|a| a.user_id != user_id);
        self.accounts.push(acc.clone());
        self.active = Some(user_id.into());
        self.save();
        acc
    }

    pub fn switch(&mut self, user_id: &str) -> Option<Account> {
        let acc = self.accounts.iter().find(|a| a.user_id == user_id).cloned()?;
        self.active = Some(user_id.into());
        self.save();
        Some(acc)
    }

    pub fn forget(&mut self, user_id: &str) -> Option<Account> {
        let acc = self.accounts.iter().find(|a| a.user_id == user_id).cloned();
        self.accounts.retain(|a| a.user_id != user_id);
        if self.active.as_deref() == Some(user_id) {
            self.active = None;
        }
        self.save();
        acc
    }

    pub fn set_location(&mut self, user_id: &str, guild: Option<&str>, channel: Option<&str>) {
        if let Some(a) = self.accounts.iter_mut().find(|a| a.user_id == user_id) {
            let (g, c) = (guild.map(String::from), channel.map(String::from));
            if a.last_guild != g || a.last_channel != c {
                a.last_guild = g;
                a.last_channel = c;
                self.save();
            }
        }
    }

    pub fn set_status(&mut self, user_id: &str, status: &str) {
        if let Some(a) = self.accounts.iter_mut().find(|a| a.user_id == user_id)
            && a.status != status {
                a.status = status.into();
                self.save();
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_switch_forget_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("xx-kaori").join("accounts.json");
        let mut s = AccountStore::open(Some(path.clone()));
        s.remember("1", "kaori", "Kaori", "0", "tok-aaaaaaaaaaaaaaaaaaaa");
        s.remember("7", "alt", "Alt Account", "0", "tok-bbbbbbbbbbbbbbbbbbbb");
        assert_eq!(s.current().unwrap().user_id, "7");
        s.set_location("7", Some("100"), Some("110"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let mut again = AccountStore::open(Some(path.clone()));
        assert_eq!(again.accounts.len(), 2);
        assert_eq!(again.current().unwrap().last_channel.as_deref(), Some("110"));
        assert_eq!(again.switch("1").unwrap().username, "kaori");
        // re-login keeps the remembered location
        again.remember("7", "alt", "Alt", "0", "tok-cccccccccccccccccccc");
        assert_eq!(again.current().unwrap().last_guild.as_deref(), Some("100"));
        again.forget("7");
        assert!(again.current().is_none());
        assert_eq!(AccountStore::open(Some(path)).accounts.len(), 1);
    }

    #[test]
    fn imports_the_python_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("session.json");
        std::fs::write(&legacy, r#"{"version":1,"active":"1","accounts":[
            {"user_id":"1","username":"kaori","display":"Kaori","token":"user.token-aaaaaaaaaaaaaaaaaaaa","saved_at":"x"},
            {"user_id":"2","username":"inkeyring","display":"K","token":""}]}"#).unwrap();
        let mut s = AccountStore::open(Some(dir.path().join("accounts.json")));
        assert_eq!(s.import_legacy(&legacy), 1);
        assert_eq!(s.current().unwrap().username, "kaori");
        assert_eq!(s.import_legacy(&legacy), 0, "only once");
    }

    #[test]
    fn corrupt_file_is_reported_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        std::fs::write(&path, "{nope").unwrap();
        let s = AccountStore::open(Some(path));
        assert!(s.accounts.is_empty() && s.error.unwrap().contains("log in again"));
    }

    #[test]
    fn handles_and_initials() {
        let a = Account {
            user_id: "1".into(), username: "neo_matrix".into(), display: "Neo Anderson".into(),
            discriminator: "0".into(), token: "abcdefghijklmnopqrst".into(), status: "online".into(),
            last_guild: None, last_channel: None, saved_at: String::new(),
        };
        assert_eq!(a.handle(), "@neo_matrix");
        assert_eq!(a.initials(), "NA");
        assert_eq!(a.masked_token(), "abcd...qrst");
    }
}
