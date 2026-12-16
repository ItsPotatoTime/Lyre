//! A Seafile account as one drive: its libraries are the folders at the
//! drive's root, and each library is reached through an OpenDAL operator of
//! its own, built when first needed. Lyre signs in once, keeps only the
//! account token Seafile hands back, and never stores the password.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::Deserialize;

use super::{Account, Loc, Provider, Secrets};

/// The keychain entry the account token is kept under.
pub const TOKEN: &str = "token";
/// What a library that is still locked says when it is opened.
pub const LOCKED: &str = "This library is encrypted. Enter its password to open it.";
/// The keychain entry remembered library passwords are kept under, together,
/// by library id, so a disconnect can remove them all.
pub const PASSWORDS: &str = "library_passwords";

fn remembered(account: &str, secrets: &dyn Secrets) -> HashMap<String, String> {
    secrets.get(account, PASSWORDS).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

/// Whose a library is, as Seafile lists it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mine,
    Shared,
    Group,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub id: String,
    /// The name the drive shows it under: Seafile's own, numbered when two
    /// libraries share one.
    pub name: String,
    /// Seafile's own name, which OpenDAL finds the library by.
    pub seafile_name: String,
    pub kind: Kind,
    pub encrypted: bool,
    pub size: u64,
    pub modified: Option<i64>,
}

/// Whether this account is a whole Seafile account, its libraries as
/// folders, rather than one library linked on its own (as before).
pub fn is_account_drive(account: &Account) -> bool {
    account.provider == Provider::Seafile && account.options.get("repo_name").is_none_or(|r| r.trim().is_empty())
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build()
}

fn endpoint(account: &Account) -> Result<String, String> {
    account
        .options
        .get("endpoint")
        .map(|e| e.trim().trim_end_matches('/').to_string())
        .filter(|e| !e.is_empty())
        .ok_or_else(|| "This Seafile drive has no server address.".to_string())
}

fn answer_error(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(401, _) | ureq::Error::Status(403, _) => super::SIGNED_OUT.into(),
        ureq::Error::Status(code, r) => {
            let body = r.into_string().unwrap_or_default();
            let said = serde_json::from_str::<serde_json::Value>(&body).ok().and_then(|v| {
                v.get("error_msg").and_then(|m| m.as_str()).map(str::to_string)
            });
            match said {
                Some(m) => m,
                None => format!("The Seafile server answered {code}."),
            }
        }
        ureq::Error::Transport(t) => format!("The Seafile server did not answer: {t}"),
    }
}

/// Sign in with an email and password and get the account token.
pub fn sign_in(endpoint: &str, email: &str, password: &str) -> Result<String, String> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    #[derive(Deserialize)]
    struct Token {
        token: String,
    }
    let r = agent()
        .post(&format!("{endpoint}/api2/auth-token/"))
        .send_form(&[("username", email.trim()), ("password", password)]);
    match r {
        Ok(r) => r.into_json::<Token>().map(|t| t.token).map_err(|_| "That is not a Seafile server.".to_string()),
        Err(ureq::Error::Status(400, r)) => {
            if r.header("X-Seafile-OTP").is_some() {
                Err("This account uses two-factor sign-in, which Lyre cannot do yet.".into())
            } else {
                Err("Seafile did not accept that email and password.".into())
            }
        }
        Err(e) => Err(answer_error(e)),
    }
}

/// Every library the account can reach: its own, shared with it, and its
/// groups', each once.
pub fn fetch_libraries(endpoint: &str, token: &str) -> Result<Vec<Library>, String> {
    #[derive(Deserialize)]
    struct Repo {
        id: String,
        name: String,
        #[serde(rename = "type", default)]
        kind: String,
        #[serde(default)]
        encrypted: bool,
        #[serde(default)]
        size: u64,
        #[serde(default)]
        mtime: Option<i64>,
    }
    let repos: Vec<Repo> = agent()
        .get(&format!("{}/api2/repos/", endpoint.trim_end_matches('/')))
        .set("Authorization", &format!("Token {token}"))
        .call()
        .map_err(answer_error)?
        .into_json()
        .map_err(|_| "The Seafile server sent a library list Lyre cannot read.".to_string())?;
    let mut seen = HashSet::new();
    let mut names: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for r in repos {
        if r.id.is_empty() || !seen.insert(r.id.clone()) {
            continue;
        }
        let n = names.entry(r.name.clone()).or_insert(0);
        *n += 1;
        let name = if *n == 1 { r.name.clone() } else { format!("{} ({n})", r.name) };
        out.push(Library {
            id: r.id,
            name,
            seafile_name: r.name,
            kind: match r.kind.as_str() {
                "srepo" => Kind::Shared,
                "grepo" => Kind::Group,
                _ => Kind::Mine,
            },
            encrypted: r.encrypted,
            size: r.size,
            modified: r.mtime.filter(|t| *t > 0),
        });
    }
    Ok(out)
}

/// Unlock an encrypted library for this account's token.
pub fn unlock(endpoint: &str, token: &str, repo_id: &str, password: &str) -> Result<(), String> {
    match agent()
        .post(&format!("{}/api2/repos/{repo_id}/", endpoint.trim_end_matches('/')))
        .set("Authorization", &format!("Token {token}"))
        .send_form(&[("password", password)])
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(400, _)) => Err("That is not the library's password.".into()),
        Err(e) => Err(answer_error(e)),
    }
}

/// Libraries already listed, by account; unlocked libraries, by account and id.
static LIBRARIES: LazyLock<Mutex<HashMap<String, Vec<Library>>>> = LazyLock::new(Default::default);
static UNLOCKED: LazyLock<Mutex<HashSet<(String, String)>>> = LazyLock::new(Default::default);

fn token(account: &Account, secrets: &dyn Secrets) -> Result<String, String> {
    secrets.get(&account.id, TOKEN).ok_or_else(|| super::SIGNED_OUT.to_string())
}

/// The account's libraries, asked of the server, and remembered for the
/// operators that open them.
pub fn libraries(account: &Account, secrets: &dyn Secrets) -> Result<Vec<Library>, String> {
    let list = fetch_libraries(&endpoint(account)?, &token(account, secrets)?)?;
    if let Ok(mut m) = LIBRARIES.lock() {
        m.insert(account.id.clone(), list.clone());
    }
    Ok(list)
}

fn library(account: &Account, secrets: &dyn Secrets, name: &str) -> Result<Library, String> {
    let known = LIBRARIES.lock().ok().and_then(|m| m.get(&account.id).cloned());
    let list = match known {
        Some(list) if list.iter().any(|l| l.name == name) => list,
        _ => libraries(account, secrets)?,
    };
    list.into_iter().find(|l| l.name == name).ok_or_else(|| format!("There is no library called {name} any more."))
}

/// Unlock a library now with this password, and keep the password in the
/// keychain when asked to.
pub fn unlock_library(account: &Account, secrets: &dyn Secrets, name: &str, password: &str, remember: bool) -> Result<(), String> {
    let lib = library(account, secrets, name)?;
    unlock(&endpoint(account)?, &token(account, secrets)?, &lib.id, password)?;
    if let Ok(mut u) = UNLOCKED.lock() {
        u.insert((account.id.clone(), lib.id.clone()));
    }
    if remember {
        let mut all = remembered(&account.id, secrets);
        all.insert(lib.id.clone(), password.to_string());
        secrets.set(&account.id, PASSWORDS, &serde_json::to_string(&all).unwrap_or_default())?;
    }
    Ok(())
}

/// The operator for one library, and the path inside it, for a location in
/// a Seafile account drive. Its first folder names the library.
pub fn resolve(
    account: &Account,
    secrets: &dyn Secrets,
    loc: &Loc,
) -> Result<(opendal::blocking::Operator, Loc), String> {
    let (name, rest) = loc.path.split_once('/').unwrap_or((&loc.path, ""));
    if name.is_empty() {
        return Err(NO_LIBRARY.into());
    }
    let inner = Loc { account: loc.account.clone(), path: rest.to_string() };
    let key = format!("{}\u{1}{name}", account.id);
    if let Some(op) = OPERATORS.lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Ok((op, inner));
    }
    let lib = library(account, secrets, name)?;
    if lib.seafile_name != lib.name {
        return Err(format!(
            "Another library is also called {}. Rename one of them in Seafile to open it here.",
            lib.seafile_name
        ));
    }
    let (endpoint, token) = (endpoint(account)?, token(account, secrets)?);
    if lib.encrypted {
        let open = UNLOCKED.lock().is_ok_and(|u| u.contains(&(account.id.clone(), lib.id.clone())));
        if !open {
            match remembered(&account.id, secrets).remove(&lib.id) {
                Some(password) => {
                    unlock(&endpoint, &token, &lib.id, &password)?;
                    if let Ok(mut u) = UNLOCKED.lock() {
                        u.insert((account.id.clone(), lib.id.clone()));
                    }
                }
                None => return Err(LOCKED.into()),
            }
        }
    }
    let builder = opendal::services::Seafile::default()
        .endpoint(&endpoint)
        .repo_name(&lib.seafile_name)
        .credential_provider(opendal::services::reqsign_seafile::StaticCredentialProvider::new(token));
    opendal::install_default();
    let op = super::finish(opendal::Operator::new(builder).map_err(super::describe)?)?;
    if let Ok(mut m) = OPERATORS.lock() {
        m.insert(key, op.clone());
    }
    Ok((op, inner))
}

/// What an action on the account's root, where only libraries are, says.
pub const NO_LIBRARY: &str = "Seafile keeps files in libraries. Open a library first.";
/// What changing a library itself says.
pub const LIBRARY_ITSELF: &str = "Libraries are created, renamed and removed in Seafile.";

static OPERATORS: LazyLock<Mutex<HashMap<String, opendal::blocking::Operator>>> = LazyLock::new(Default::default);

/// Forget what was learned about an account: its libraries, operators and
/// unlocked libraries.
pub fn forget(account: &str) {
    if let Ok(mut m) = LIBRARIES.lock() {
        m.remove(account);
    }
    if let Ok(mut m) = OPERATORS.lock() {
        m.retain(|k, _| !k.starts_with(&format!("{account}\u{1}")));
    }
    if let Ok(mut u) = UNLOCKED.lock() {
        u.retain(|(a, _)| a != account);
    }
}

/// The library a location is in, for a Seafile account drive.
pub fn library_of(loc: &Loc) -> &str {
    loc.path.split('/').next().unwrap_or("")
}

/// What the account says about itself: its email and how full it is. A
/// server that will not say leaves those blank; the drive works regardless.
pub fn usage(account: &Account, secrets: &dyn Secrets) -> super::Info {
    #[derive(Deserialize)]
    struct About {
        email: Option<String>,
        usage: Option<i64>,
        total: Option<i64>,
    }
    let about = (|| -> Option<About> {
        agent()
            .get(&format!("{}/api2/account/info/", endpoint(account).ok()?))
            .set("Authorization", &format!("Token {}", token(account, secrets).ok()?))
            .call()
            .ok()?
            .into_json()
            .ok()
    })();
    let positive = |n: Option<i64>| n.filter(|n| *n >= 0).map(|n| n as u64);
    match about {
        Some(a) => super::Info { email: a.email, used: positive(a.usage), total: positive(a.total).filter(|t| *t > 0) },
        None => super::Info { email: None, used: None, total: None },
    }
}

/// Sign a new Seafile account drive in: exchange the password for a token and
/// keep only the token.
pub fn link(account: &Account, secrets: &dyn Secrets, password: &str) -> Result<(), String> {
    let email = account.options.get("username").cloned().unwrap_or_default();
    let token = sign_in(&endpoint(account)?, &email, password)?;
    secrets.set(&account.id, TOKEN, &token)
}
