//! Cloud drives: accounts the person links, where their secrets are kept, the
//! locations inside them, and the storage operator that reaches each one.
//!
//! Every network call runs on a worker thread through OpenDAL's blocking API;
//! the window only ever sees the answers, through `CloudMsg`.

pub mod oauth;
pub mod cache;
pub mod gdocs;
pub mod ops;
pub mod seafile;
pub mod sync;
pub mod syncer;
#[cfg(test)]
pub mod davtest;
#[cfg(test)]
pub mod seafiletest;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};

/// The scheme cloud locations are written with, in pins and in entry paths.
pub const SCHEME: &str = "cloud://";

/// The services a drive can live on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Provider {
    GoogleDrive,
    OneDrive,
    Dropbox,
    WebDav,
    Seafile,
    S3,
    Sftp,
    /// An in-memory drive, for tests and headless scenes. Never offered.
    Memory,
}

impl Provider {
    /// The order the add dialog offers them in: Google Drive first.
    pub const OFFERED: [Provider; 7] = [
        Provider::GoogleDrive,
        Provider::OneDrive,
        Provider::Dropbox,
        Provider::WebDav,
        Provider::Seafile,
        Provider::S3,
        Provider::Sftp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Provider::GoogleDrive => "Google Drive",
            Provider::OneDrive => "OneDrive",
            Provider::Dropbox => "Dropbox",
            Provider::WebDav => "WebDAV / Nextcloud",
            Provider::Seafile => "Seafile",
            Provider::S3 => "S3-compatible",
            Provider::Sftp => "SFTP",
            Provider::Memory => "Test drive",
        }
    }

    /// A line under the name in the provider picker.
    pub fn blurb(self) -> &'static str {
        match self {
            Provider::GoogleDrive => "Sign in with Google",
            Provider::OneDrive => "Sign in with Microsoft",
            Provider::Dropbox => "Sign in with Dropbox",
            Provider::WebDav => "Nextcloud, ownCloud, any server",
            Provider::Seafile => "A Seafile account and all its libraries",
            Provider::S3 => "S3, B2, MinIO, R2, Wasabi",
            Provider::Sftp => "Any server you reach over SSH",
            Provider::Memory => "Kept in memory",
        }
    }

    /// OpenDAL's name for the service.
    pub fn scheme(self) -> &'static str {
        match self {
            Provider::GoogleDrive => "gdrive",
            Provider::OneDrive => "onedrive",
            Provider::Dropbox => "dropbox",
            Provider::WebDav => "webdav",
            Provider::Seafile => "seafile",
            Provider::S3 => "s3",
            Provider::Sftp => "sftp",
            Provider::Memory => "memory",
        }
    }

    /// Whether the person signs in through the browser rather than a form.
    pub fn uses_oauth(self) -> bool {
        matches!(self, Provider::GoogleDrive | Provider::OneDrive | Provider::Dropbox)
    }

    /// Whether this build can reach the service. OpenDAL's SFTP backend drives
    /// the system's ssh client through a control socket, which only Unix has.
    pub fn available(self) -> bool {
        !matches!(self, Provider::Sftp) || cfg!(unix)
    }

    /// The brand colours the drive mark is drawn in, or Lyre's own hues where Lyre draws its own.
    pub fn colors(self) -> [&'static str; 3] {
        match self {
            Provider::GoogleDrive => ["#1fa463", "#ffd04b", "#4687f4"],
            // Plain hues of Lyre's own where Lyre draws its own mark.
            Provider::OneDrive => ["#3b82d6", "#ffffff", "#ffffff"],
            Provider::Dropbox => ["#0061fe", "#0061fe", "#3d8bff"],
            Provider::WebDav => ["#3d6f8e", "#5a8bab", "#c9e6f5"],
            Provider::Seafile => ["#ff9800", "#ff9800", "#ffb74d"],
            Provider::S3 => ["#2e8b6e", "#24705a", "#7fd1b4"],
            Provider::Sftp => ["#4a5866", "#6c7a89", "#8e9aa6"],
            Provider::Memory => ["#7a7a7a", "#9a9a9a", "#bababa"],
        }
    }

    /// The form fields a credential provider asks for, as (key, label, secret).
    /// OAuth providers ask for nothing here: the browser does it.
    pub fn fields(self) -> &'static [Field] {
        match self {
            Provider::WebDav => &[
                Field { key: "endpoint", label: "Server address", hint: "https://cloud.example.com/remote.php/dav/files/you", secret: false },
                Field { key: "username", label: "User name", hint: "", secret: false },
                Field { key: "password", label: "App password", hint: "Create one under Settings > Security", secret: true },
            ],
            Provider::Seafile => &[
                Field { key: "endpoint", label: "Server address", hint: "https://seafile.example.com", secret: false },
                Field { key: "username", label: "Email", hint: "", secret: false },
                Field { key: "password", label: "Password", hint: "Lyre keeps only a sign-in token, not the password", secret: true },
            ],
            Provider::S3 => &[
                Field { key: "endpoint", label: "Endpoint", hint: "https://s3.eu-central-1.amazonaws.com", secret: false },
                Field { key: "region", label: "Region", hint: "eu-central-1, or auto", secret: false },
                Field { key: "bucket", label: "Bucket", hint: "", secret: false },
                Field { key: "access_key_id", label: "Access key ID", hint: "", secret: false },
                Field { key: "secret_access_key", label: "Secret access key", hint: "", secret: true },
            ],
            Provider::Sftp => &[
                Field { key: "endpoint", label: "Server", hint: "ssh://user@host:22", secret: false },
                Field { key: "user", label: "User name", hint: "", secret: false },
                Field { key: "key", label: "Private key file", hint: "~/.ssh/id_ed25519 (optional)", secret: false },
                Field { key: "root", label: "Folder", hint: "/home/you (optional)", secret: false },
            ],
            _ => &[],
        }
    }
}

/// One input of a provider's form.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub secret: bool,
}

/// A linked drive, as kept in Lyre's settings. Secrets are not in here: they
/// are in the OS keychain under the account's id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub provider: Provider,
    /// What the person calls it; empty means the provider's own name.
    pub nickname: String,
    /// The signed-in address or user name, shown under the nickname.
    pub email: String,
    /// Non-secret connection settings: server address, bucket, user name.
    pub options: BTreeMap<String, String>,
    /// Signed in through the Google client built into this copy of Lyre, rather
    /// than one the person registered. Refreshing has to use the same client.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub builtin: bool,
}

impl Account {
    /// The name drawn on the drive's card, in the rail and in breadcrumbs.
    pub fn title(&self) -> String {
        if self.nickname.trim().is_empty() {
            self.provider.label().to_string()
        } else {
            self.nickname.trim().to_string()
        }
    }
}

/// The OAuth client the person registered for a provider, kept so a second
/// account of the same provider only needs "Sign in". The secret is in the
/// keychain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedClient {
    pub provider: Provider,
    pub client_id: String,
}

/// Lyre's own Google client, compiled in from the build environment
/// (`LYRE_GOOGLE_CLIENT_ID`, `LYRE_GOOGLE_CLIENT_SECRET`) and never kept in the
/// repository. A build without both falls back to the person's own client.
/// Google treats a desktop client's secret as public: anyone can read it out of
/// a shipped binary, and PKCE, not the secret, is what protects the sign-in.
pub fn builtin_google() -> Option<(&'static str, &'static str)> {
    builtin_pair(option_env!("LYRE_GOOGLE_CLIENT_ID"), option_env!("LYRE_GOOGLE_CLIENT_SECRET"))
}

fn builtin_pair(id: Option<&'static str>, secret: Option<&'static str>) -> Option<(&'static str, &'static str)> {
    let (id, secret) = (id?.trim(), secret?.trim());
    (!id.is_empty() && !secret.is_empty()).then_some((id, secret))
}

/// What a drive signed in through a built-in client says in a build without one.
pub const NO_BUILTIN: &str = "This copy of Lyre has no built-in Google sign-in. Sign in again with your own client ID.";

/// Whether a drive's error is cured by signing in again.
pub fn needs_sign_in(error: &str) -> bool {
    error == SIGNED_OUT || error == NO_BUILTIN
}

/// The OAuth client an account refreshes through: the built-in one it was
/// signed in with, or the person's own, whose secret is in the keychain.
fn oauth_client(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient]) -> Result<(String, Option<String>), String> {
    oauth_client_with(account, secrets, clients, builtin_google())
}

fn oauth_client_with(
    account: &Account,
    secrets: &dyn Secrets,
    clients: &[SavedClient],
    builtin: Option<(&str, &str)>,
) -> Result<(String, Option<String>), String> {
    if account.builtin {
        return match (account.provider, builtin) {
            (Provider::GoogleDrive, Some((id, secret))) => Ok((id.to_string(), Some(secret.to_string()))),
            _ => Err(NO_BUILTIN.into()),
        };
    }
    let client = clients
        .iter()
        .find(|c| c.provider == account.provider)
        .ok_or_else(|| format!("{} needs its app registration again. Sign in again to set it.", account.provider.label()))?;
    Ok((client.client_id.clone(), secrets.get(&client_key(account.provider), "client_secret")))
}

/// A fresh account id: unique per machine, never reused, and safe in a URI.
pub fn new_account_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    h.write_u64(COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    format!("{:012x}", h.finish() & 0xffff_ffff_ffff)
}

// --------------------------------------------------------------- locations ----

/// A folder or file inside a linked drive. `path` is relative to the drive's
/// root, '/'-separated, with no leading or trailing slash; "" is the root.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Loc {
    pub account: String,
    pub path: String,
}

impl Loc {
    pub fn root(account: &str) -> Loc {
        Loc { account: account.to_string(), path: String::new() }
    }

    /// Read `cloud://<account>/<path>`. Anything else, a local path included,
    /// is not a cloud location.
    pub fn parse(text: &str) -> Option<Loc> {
        let rest = text.strip_prefix(SCHEME)?;
        let (account, path) = rest.split_once('/').unwrap_or((rest, ""));
        if account.is_empty() || !account.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return None;
        }
        Some(Loc { account: account.to_string(), path: normalize(path)? })
    }

    pub fn to_uri(&self) -> String {
        if self.path.is_empty() {
            format!("{SCHEME}{}/", self.account)
        } else {
            format!("{SCHEME}{}/{}", self.account, self.path)
        }
    }

    pub fn is_root(&self) -> bool {
        self.path.is_empty()
    }

    /// The item named `name` inside this folder.
    pub fn join(&self, name: &str) -> Loc {
        let name = name.trim_matches('/');
        let path = if self.path.is_empty() { name.to_string() } else { format!("{}/{name}", self.path) };
        Loc { account: self.account.clone(), path }
    }

    pub fn parent(&self) -> Option<Loc> {
        if self.path.is_empty() {
            return None;
        }
        let path = self.path.rsplit_once('/').map(|(head, _)| head.to_string()).unwrap_or_default();
        Some(Loc { account: self.account.clone(), path })
    }

    /// The last segment; empty at the root.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }

    /// Each folder from the root down to this one, for breadcrumbs.
    pub fn ancestry(&self) -> Vec<Loc> {
        let mut out = vec![Loc::root(&self.account)];
        let mut at = Loc::root(&self.account);
        for part in self.path.split('/').filter(|p| !p.is_empty()) {
            at = at.join(part);
            out.push(at.clone());
        }
        out
    }

    /// The path OpenDAL takes for this folder when listing it.
    pub fn dir_path(&self) -> String {
        if self.path.is_empty() { "/".to_string() } else { format!("{}/", self.path) }
    }
}

/// Tidy a typed path: no empty, "." or ".." segments, no backslashes. A ".."
/// is refused rather than resolved, so a location cannot climb out of a drive.
fn normalize(path: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return None,
            p => parts.push(p),
        }
    }
    Some(parts.join("/"))
}

/// Whether a path string names a cloud location.
pub fn is_cloud(path: &str) -> bool {
    path.starts_with(SCHEME)
}

// ----------------------------------------------------------------- secrets ----

/// Where secrets go. The keychain in the app; memory in tests.
pub trait Secrets: Send + Sync {
    fn get(&self, account: &str, field: &str) -> Option<String>;
    fn set(&self, account: &str, field: &str, value: &str) -> Result<(), String>;
    fn delete(&self, account: &str, field: &str);
}

/// The keychain's service name; the user name is "<account>:<field>".
const KEYCHAIN_SERVICE: &str = "Lyre cloud drives";

/// Every field an account may have stored, so a disconnect removes them all.
pub const SECRET_FIELDS: [&str; 6] = ["refresh_token", "password", "secret_access_key", "client_secret", seafile::TOKEN, seafile::PASSWORDS];

pub struct Keychain;

impl Secrets for Keychain {
    fn get(&self, account: &str, field: &str) -> Option<String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, &format!("{account}:{field}"))
            .ok()?
            .get_password()
            .ok()
    }

    fn set(&self, account: &str, field: &str, value: &str) -> Result<(), String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, &format!("{account}:{field}"))
            .and_then(|e| e.set_password(value))
            .map_err(|e| format!("The system keychain refused to store it: {e}"))
    }

    fn delete(&self, account: &str, field: &str) {
        if let Ok(e) = keyring::Entry::new(KEYCHAIN_SERVICE, &format!("{account}:{field}")) {
            let _ = e.delete_credential();
        }
    }
}

/// Secrets held in memory, for tests and headless scenes.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl Secrets for MemorySecrets {
    fn get(&self, account: &str, field: &str) -> Option<String> {
        self.0.lock().ok()?.get(&format!("{account}:{field}")).cloned()
    }

    fn set(&self, account: &str, field: &str, value: &str) -> Result<(), String> {
        self.0
            .lock()
            .map_err(|_| "secrets poisoned".to_string())?
            .insert(format!("{account}:{field}"), value.to_string());
        Ok(())
    }

    fn delete(&self, account: &str, field: &str) {
        if let Ok(mut m) = self.0.lock() {
            m.remove(&format!("{account}:{field}"));
        }
    }
}

/// The keychain key a provider's saved OAuth client secret is stored under.
pub fn client_key(provider: Provider) -> String {
    format!("client-{}", provider.scheme())
}

/// Forget everything an account stored.
pub fn forget_secrets(secrets: &dyn Secrets, account: &str) {
    for field in SECRET_FIELDS {
        secrets.delete(account, field);
    }
}

// -------------------------------------------------------------- persistence ----

/// The settings keys the account list and saved clients live under.
pub const PREFS_ACCOUNTS: &str = "cloud_accounts";
pub const PREFS_CLIENTS: &str = "cloud_clients";

pub fn load_accounts(prefs: &rune::prefs::Prefs) -> (Vec<Account>, Vec<SavedClient>) {
    let accounts: Vec<Account> = prefs.get(PREFS_ACCOUNTS).unwrap_or_default();
    let clients: Vec<SavedClient> = prefs.get(PREFS_CLIENTS).unwrap_or_default();
    (accounts.into_iter().filter(|a| a.provider != Provider::Memory).collect(), clients)
}

/// The settings the drive list is saved as, by key. Test drives are never kept.
pub fn accounts_prefs(accounts: &[Account], clients: &[SavedClient]) -> [(&'static str, serde_json::Value); 2] {
    let kept: Vec<&Account> = accounts.iter().filter(|a| a.provider != Provider::Memory).collect();
    [
        (PREFS_ACCOUNTS, serde_json::to_value(kept).unwrap_or_default()),
        (PREFS_CLIENTS, serde_json::to_value(clients).unwrap_or_default()),
    ]
}

// ---------------------------------------------------------------- operator ----

/// The runtime OpenDAL's blocking API runs on. Two workers are plenty: every
/// call is made from a worker thread of Lyre's own and waits on its answer.
static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("lyre-cloud")
        .enable_all()
        .build()
        .expect("the cloud runtime starts")
});

/// Operators already built, by account id, so a listing does not sign in again.
static OPERATORS: LazyLock<Mutex<HashMap<String, opendal::blocking::Operator>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Memory drives keep their operator here: a memory backend forgets everything
/// when its operator is dropped, so it is built once and shared.
static MEMORY_DRIVES: LazyLock<Mutex<HashMap<String, opendal::blocking::Operator>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The configuration OpenDAL is given for an account: its non-secret options
/// and the secrets read from the keychain.
pub fn config(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient]) -> Result<Vec<(String, String)>, String> {
    let mut kv: Vec<(String, String)> = account
        .options
        .iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .map(|(k, v)| (k.clone(), v.trim().to_string()))
        .collect();
    if account.provider.uses_oauth() {
        let (client_id, client_secret) = oauth_client(account, secrets, clients)?;
        let refresh = secrets
            .get(&account.id, "refresh_token")
            .ok_or(SIGNED_OUT)?;
        kv.push(("client_id".into(), client_id));
        if let Some(secret) = client_secret {
            kv.push(("client_secret".into(), secret));
        }
        kv.push(("refresh_token".into(), refresh));
    } else {
        for field in account.provider.fields().iter().filter(|f| f.secret) {
            if let Some(v) = secrets.get(&account.id, field.key) {
                kv.push((field.key.to_string(), v));
            }
        }
    }
    if account.provider == Provider::S3 {
        // Without this OpenDAL also reads ~/.aws and the environment, which
        // would mix the machine's own credentials into the person's drive.
        kv.push(("disable_config_load".into(), "true".into()));
        if !kv.iter().any(|(k, _)| k == "region") {
            kv.push(("region".into(), "auto".into()));
        }
    }
    Ok(kv)
}

/// Build the storage operator for a configuration.
pub fn build(provider: Provider, kv: Vec<(String, String)>) -> Result<opendal::blocking::Operator, String> {
    opendal::install_default();
    let _guard = RUNTIME.enter();
    let op = opendal::Operator::via_iter(provider.scheme(), kv).map_err(describe)?;
    finish(op)
}

/// Add the timeout and retry layers and make the operator blocking.
pub fn finish(op: opendal::Operator) -> Result<opendal::blocking::Operator, String> {
    opendal::install_default();
    let _guard = RUNTIME.enter();
    let op = op
        .layer(opendal::layers::TimeoutLayer::new().with_timeout(std::time::Duration::from_secs(60)))
        // Short waits: a drive that does not answer should say so in seconds,
        // not after the default backoff of one, two and four seconds a call.
        .layer(
            opendal::layers::RetryLayer::new()
                .with_max_times(3)
                .with_min_delay(std::time::Duration::from_millis(250))
                .with_max_delay(std::time::Duration::from_secs(2))
                .with_jitter(),
        );
    opendal::blocking::Operator::new(op).map_err(describe)
}

/// The operator for a linked account, built once and kept.
pub fn operator(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient]) -> Result<opendal::blocking::Operator, String> {
    if account.provider == Provider::Memory {
        return Ok(memory_drive(&account.id));
    }
    if let Some(op) = OPERATORS.lock().ok().and_then(|m| m.get(&account.id).cloned()) {
        return Ok(op);
    }
    let op = build(account.provider, config(account, secrets, clients)?)?;
    if let Ok(mut m) = OPERATORS.lock() {
        m.insert(account.id.clone(), op.clone());
    }
    Ok(op)
}

/// The operator that serves a location, and the location as that operator
/// sees it. Most drives have one operator; a Seafile account has one per
/// library, named by the location's first folder.
pub fn resolve(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient], loc: &Loc) -> Result<(opendal::blocking::Operator, Loc), String> {
    if seafile::is_account_drive(account) {
        return seafile::resolve(account, secrets, loc);
    }
    Ok((operator(account, secrets, clients)?, loc.clone()))
}

/// List a folder of a linked drive. A Seafile account's root lists its libraries.
pub fn list_at(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient], loc: &Loc) -> Result<Vec<Item>, String> {
    if seafile::is_account_drive(account) && loc.is_root() {
        return Ok(seafile::libraries(account, secrets)?.into_iter().map(library_item).collect());
    }
    let (op, inner) = resolve(account, secrets, clients, loc)?;
    list(&op, &inner)
}

/// The type a Seafile library is listed with, read back by `library_mark`.
const LIBRARY_MIME: &str = "application/x-seafile-library";

fn library_item(lib: seafile::Library) -> Item {
    let kind = match lib.kind {
        seafile::Kind::Mine => "mine",
        seafile::Kind::Shared => "shared",
        seafile::Kind::Group => "group",
    };
    let lock = if lib.encrypted { ";encrypted" } else { "" };
    Item { name: lib.name, is_dir: true, size: lib.size, modified: lib.modified, mime: Some(format!("{LIBRARY_MIME};{kind}{lock}")) }
}

/// For a listed Seafile library: whose it is and whether it is encrypted.
pub fn library_mark(mime: Option<&str>) -> Option<(seafile::Kind, bool)> {
    let rest = mime?.strip_prefix(LIBRARY_MIME)?.strip_prefix(';')?;
    let kind = match rest.split(';').next()? {
        "shared" => seafile::Kind::Shared,
        "group" => seafile::Kind::Group,
        _ => seafile::Kind::Mine,
    };
    Some((kind, rest.contains("encrypted")))
}

/// Drop a kept operator, after a disconnect or a failed sign-in.
pub fn forget_operator(account: &str) {
    seafile::forget(account);
    gdocs::forget(account);
    if let Ok(mut m) = OPERATORS.lock() {
        m.remove(account);
    }
}

/// The shared in-memory drive for an id.
pub fn memory_drive(id: &str) -> opendal::blocking::Operator {
    let mut drives = MEMORY_DRIVES.lock().unwrap_or_else(|e| e.into_inner());
    drives
        .entry(id.to_string())
        .or_insert_with(|| build(Provider::Memory, Vec::new()).expect("a memory drive builds"))
        .clone()
}

/// What a drive says once its sign-in no longer works. Its card then offers
/// Sign in again, which keeps the drive, its nickname and its pins.
pub const SIGNED_OUT: &str = "The sign-in has expired. Sign in again to reach this drive.";

/// An OpenDAL error in words a person can act on.
pub fn describe(e: opendal::Error) -> String {
    use opendal::ErrorKind as K;
    // A refresh the service refused: OpenDAL passes the token endpoint's answer on.
    if e.to_string().contains("invalid_grant") {
        return SIGNED_OUT.into();
    }
    match e.kind() {
        K::NotFound => "It is not there any more.".into(),
        K::PermissionDenied => "The drive refused: this account has no permission for that.".into(),
        K::AlreadyExists => "Something with that name is already there.".into(),
        K::RateLimited => "The service is busy. Try again in a moment.".into(),
        K::ConfigInvalid => format!("The settings are not right: {}", e.message()),
        K::Unsupported => "This drive does not support that.".into(),
        _ => {
            let msg = e.message().to_string();
            if msg.is_empty() { e.to_string() } else { msg }
        }
    }
}

// --------------------------------------------------------------- the drives ----

/// What a drive reports about itself: who is signed in and how full it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub email: Option<String>,
    pub used: Option<u64>,
    pub total: Option<u64>,
}

/// How a drive's card is drawn.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Connecting,
    Ready(Info),
    Failed(String),
}

/// One item listed in a remote folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<i64>,
    /// Google's own document types, which have no bytes to download.
    pub mime: Option<String>,
}

/// List one folder.
pub fn list(op: &opendal::blocking::Operator, loc: &Loc) -> Result<Vec<Item>, String> {
    let dir = loc.dir_path();
    let entries = op.list(&dir).map_err(describe)?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let path = entry.path().trim_end_matches('/');
        // OpenDAL lists the folder itself first on some services.
        if path.is_empty() || entry.path() == dir || path == loc.path {
            continue;
        }
        let meta = entry.metadata();
        let name = entry.name().trim_end_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        out.push(Item {
            name,
            is_dir: meta.is_dir(),
            size: meta.content_length(),
            modified: meta.last_modified().map(|t| t.into_inner().as_second()),
            mime: meta.content_type().map(str::to_string),
        });
    }
    Ok(out)
}

/// Whether a Drive item is one of Google's own document types.
pub fn is_google_native(mime: Option<&str>) -> bool {
    mime.is_some_and(|m| m.starts_with("application/vnd.google-apps.") && m != "application/vnd.google-apps.folder")
}

/// Ask a drive who is signed in and how full it is. The OAuth providers answer
/// through their own APIs; the rest only prove they can be listed.
pub fn info(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient]) -> Result<Info, String> {
    if account.provider.uses_oauth() {
        let token = access_token(account, secrets, clients)?;
        return oauth::about(account.provider, &token);
    }
    if seafile::is_account_drive(account) {
        seafile::libraries(account, secrets)?;
        return Ok(seafile::usage(account, secrets));
    }
    let op = operator(account, secrets, clients)?;
    op.list("/").map_err(describe)?;
    Ok(Info { email: None, used: None, total: None })
}

/// A fresh access token for a drive that signs in through the browser.
pub fn access_token(account: &Account, secrets: &dyn Secrets, clients: &[SavedClient]) -> Result<String, String> {
    let (client_id, secret) = oauth_client(account, secrets, clients)?;
    let refresh = secrets.get(&account.id, "refresh_token").ok_or(SIGNED_OUT)?;
    let (token, rotated) = oauth::refresh(account.provider, &client_id, secret.as_deref(), &refresh)?;
    if let Some(rotated) = rotated {
        // Kept so the next launch signs in with the token the service
        // now expects; the kept operator still holds a valid one.
        let _ = secrets.set(&account.id, "refresh_token", &rotated);
    }
    Ok(token)
}

/// Messages from cloud workers, drained by the window.
pub enum CloudMsg {
    /// A drive's card state.
    Status { account: String, status: Status },
    /// A folder's listing, or why it could not be read.
    Listed { loc: Loc, result: Result<Vec<Item>, String>, ms: f64 },
    /// The add dialog's connection test or sign-in finished.
    Added { result: Result<Added, String> },
    /// A cloud job's progress and outcome.
    Op(ops::OpMsg),
    /// Where a synced folder stands.
    Sync { id: String, status: syncer::RootStatus },
    /// A locked library was unlocked, or why not.
    Unlocked { loc: Loc, result: Result<(), String> },
    /// Whether a saved drive path is a folder, for the rail and favorites.
    Kind { loc: Loc, is_dir: Result<bool, String>, google: Option<Option<i64>> },
    /// The page that opens a Google document, or why it was not found.
    Browse { loc: Loc, result: Result<String, String> },
}

/// A drive that is ready to be saved, with what was learned connecting to it.
#[derive(Clone, Debug)]
pub struct Added {
    pub account: Account,
    pub info: Info,
}

/// The sending end every cloud worker uses, with the window's waker.
#[derive(Clone)]
pub struct Sender {
    pub tx: std::sync::mpsc::Sender<CloudMsg>,
    pub wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Sender {
    pub fn send(&self, msg: CloudMsg) {
        if self.tx.send(msg).is_ok()
            && let Some(wake) = &self.wake
        {
            wake();
        }
    }
}

/// Read every drive's card state, each on its own thread so one slow or
/// offline service cannot hold back the others.
pub fn refresh_all(accounts: &[Account], clients: &[SavedClient], secrets: Arc<dyn Secrets>, out: &Sender) {
    for account in accounts.iter().cloned() {
        let clients = clients.to_vec();
        let secrets = secrets.clone();
        let out = out.clone();
        std::thread::spawn(move || {
            let status = match info(&account, secrets.as_ref(), &clients) {
                Ok(info) => Status::Ready(info),
                Err(e) => Status::Failed(e),
            };
            out.send(CloudMsg::Status { account: account.id.clone(), status });
        });
    }
}

/// List a remote folder on a worker thread.
pub fn spawn_list(account: Account, clients: Vec<SavedClient>, secrets: Arc<dyn Secrets>, loc: Loc, out: Sender) {
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let result = list_at(&account, secrets.as_ref(), &clients, &loc);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        out.send(CloudMsg::Listed { loc, result, ms });
    });
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        crate::shell::open_default(url)
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_location_round_trips_through_its_uri() {
        let loc = Loc::parse("cloud://a1b2/Photos/2026/trip.jpg").unwrap();
        assert_eq!(loc.account, "a1b2");
        assert_eq!(loc.path, "Photos/2026/trip.jpg");
        assert_eq!(loc.to_uri(), "cloud://a1b2/Photos/2026/trip.jpg");
        assert_eq!(Loc::parse(&loc.to_uri()), Some(loc));
        let root = Loc::parse("cloud://a1b2/").unwrap();
        assert!(root.is_root());
        assert_eq!(root.to_uri(), "cloud://a1b2/");
        assert_eq!(Loc::parse("cloud://a1b2"), Some(root));
    }

    #[test]
    fn a_location_is_tidied_and_cannot_climb_out() {
        assert_eq!(Loc::parse("cloud://x//a/./b/").unwrap().path, "a/b");
        assert_eq!(Loc::parse("cloud://x/a\\b").unwrap().path, "a/b");
        assert_eq!(Loc::parse("cloud://x/a/../b"), None);
        assert_eq!(Loc::parse("cloud:///a"), None);
        assert_eq!(Loc::parse("cloud://x y/a"), None);
        assert_eq!(Loc::parse("C:\\Users"), None);
        assert_eq!(Loc::parse("/home/me"), None);
    }

    #[test]
    fn joining_and_parents_walk_the_tree() {
        let root = Loc::root("d");
        let a = root.join("Work");
        let b = a.join("Q4 report.docx");
        assert_eq!(b.path, "Work/Q4 report.docx");
        assert_eq!(b.name(), "Q4 report.docx");
        assert_eq!(b.parent(), Some(a.clone()));
        assert_eq!(a.parent(), Some(root.clone()));
        assert_eq!(root.parent(), None);
        assert_eq!(b.ancestry(), vec![root.clone(), a.clone(), b.clone()]);
        assert_eq!(root.dir_path(), "/");
        assert_eq!(a.dir_path(), "Work/");
    }

    #[test]
    fn ids_are_unique_and_uri_safe() {
        let a = new_account_id();
        let b = new_account_id();
        assert_ne!(a, b);
        assert!(Loc::parse(&format!("cloud://{a}/x")).is_some());
    }

    #[test]
    fn accounts_round_trip_through_settings_without_their_secrets() {
        let id = format!("lyre-cloud-test-{}", new_account_id());
        let mut options = BTreeMap::new();
        options.insert("endpoint".to_string(), "https://dav.example.com".to_string());
        options.insert("username".to_string(), "kim".to_string());
        let accounts = vec![
            Account { id: "g1".into(), provider: Provider::GoogleDrive, nickname: "Work".into(), email: "kim@example.com".into(), options: BTreeMap::new(), builtin: false },
            Account { id: "g2".into(), provider: Provider::GoogleDrive, nickname: String::new(), email: "kim.home@example.com".into(), options: BTreeMap::new(), builtin: false },
            Account { id: "w1".into(), provider: Provider::WebDav, nickname: "Nextcloud".into(), email: "kim".into(), options, builtin: false },
            Account { id: "m1".into(), provider: Provider::Memory, nickname: "Scratch".into(), email: String::new(), options: BTreeMap::new(), builtin: false },
        ];
        let clients = vec![SavedClient { provider: Provider::GoogleDrive, client_id: "123.apps.googleusercontent.com".into() }];
        {
            let mut prefs = rune::prefs::Prefs::open(&id);
            for (key, value) in accounts_prefs(&accounts, &clients) {
                prefs.set(key, &value).unwrap();
            }
        }
        let prefs = rune::prefs::Prefs::open(&id);
        let (back, back_clients) = load_accounts(&prefs);
        // The memory drive is a test fixture and never written.
        assert_eq!(back, accounts[..3].to_vec());
        assert_eq!(back_clients, clients);
        assert_eq!(back[1].title(), "Google Drive");
        assert_eq!(back[0].title(), "Work");
        let stored = serde_json::to_string(&back).unwrap();
        assert!(!stored.contains("password") && !stored.contains("token"));
    }

    #[test]
    fn credentials_come_from_secrets_and_never_from_options() {
        let secrets = MemorySecrets::default();
        let mut options = BTreeMap::new();
        options.insert("endpoint".to_string(), "https://dav.example.com".to_string());
        options.insert("username".to_string(), "kim".to_string());
        let dav = Account { id: "w1".into(), provider: Provider::WebDav, nickname: String::new(), email: String::new(), options, builtin: false };
        secrets.set("w1", "password", "app-pass").unwrap();
        let kv = config(&dav, &secrets, &[]).unwrap();
        assert!(kv.contains(&("password".into(), "app-pass".into())));
        assert!(kv.contains(&("username".into(), "kim".into())));

        let g = Account { id: "g1".into(), provider: Provider::GoogleDrive, nickname: String::new(), email: String::new(), options: BTreeMap::new(), builtin: false };
        assert!(config(&g, &secrets, &[]).is_err(), "no saved client");
        let clients = vec![SavedClient { provider: Provider::GoogleDrive, client_id: "cid".into() }];
        assert!(config(&g, &secrets, &clients).is_err(), "no refresh token");
        secrets.set("g1", "refresh_token", "rt").unwrap();
        secrets.set(&client_key(Provider::GoogleDrive), "client_secret", "cs").unwrap();
        let kv = config(&g, &secrets, &clients).unwrap();
        assert!(kv.contains(&("client_id".into(), "cid".into())));
        assert!(kv.contains(&("client_secret".into(), "cs".into())));
        assert!(kv.contains(&("refresh_token".into(), "rt".into())));
        forget_secrets(&secrets, "g1");
        assert_eq!(secrets.get("g1", "refresh_token"), None);
    }

    #[test]
    fn a_memory_drive_lists_what_was_written() {
        let id = format!("mem-{}", new_account_id());
        let op = memory_drive(&id);
        op.write("Docs/a.txt", b"hello".to_vec()).unwrap();
        op.create_dir("Docs/Sub/").unwrap();
        op.write("top.md", b"x".to_vec()).unwrap();
        let root = list(&op, &Loc::root(&id)).unwrap();
        let mut names: Vec<_> = root.iter().map(|i| (i.name.clone(), i.is_dir)).collect();
        names.sort();
        assert_eq!(names, vec![("Docs".into(), true), ("top.md".into(), false)]);
        let docs = list(&op, &Loc::root(&id).join("Docs")).unwrap();
        let mut names: Vec<_> = docs.iter().map(|i| (i.name.clone(), i.is_dir, i.size)).collect();
        names.sort();
        assert_eq!(names, vec![("Sub".into(), true, 0), ("a.txt".into(), false, 5)]);
    }

    #[test]
    fn sftp_is_offered_only_where_it_builds() {
        assert_eq!(Provider::Sftp.available(), cfg!(unix));
        assert!(Provider::OFFERED[0] == Provider::GoogleDrive);
        assert!(Provider::OFFERED.iter().all(|p| *p != Provider::Memory));
    }

    /// The built-in client is used only when the build had both values; an empty
    /// or missing one leaves the person's own client as the only way in.
    #[test]
    fn the_built_in_google_client_needs_both_values() {
        assert_eq!(builtin_pair(Some("id"), Some("secret")), Some(("id", "secret")));
        assert_eq!(builtin_pair(Some(" id "), Some(" secret ")), Some(("id", "secret")));
        assert_eq!(builtin_pair(Some("id"), None), None);
        assert_eq!(builtin_pair(None, Some("secret")), None);
        assert_eq!(builtin_pair(Some(""), Some("secret")), None);
        assert_eq!(builtin_pair(Some("id"), Some("  ")), None);
    }

    /// A drive refreshes through the client it signed in with: the built-in one
    /// never comes from the keychain or the saved clients, and a build without
    /// it asks for a new sign-in rather than trying the wrong client.
    #[test]
    fn a_drive_refreshes_through_the_client_it_signed_in_with() {
        let secrets = MemorySecrets::default();
        secrets.set(&client_key(Provider::GoogleDrive), "client_secret", "own-secret").unwrap();
        let clients = vec![SavedClient { provider: Provider::GoogleDrive, client_id: "own-id".into() }];
        let mut g = Account { id: "g1".into(), provider: Provider::GoogleDrive, nickname: String::new(), email: String::new(), options: BTreeMap::new(), builtin: false };
        let own = oauth_client_with(&g, &secrets, &clients, Some(("lyre-id", "lyre-secret"))).unwrap();
        assert_eq!(own, ("own-id".to_string(), Some("own-secret".to_string())));
        g.builtin = true;
        let lyre = oauth_client_with(&g, &secrets, &clients, Some(("lyre-id", "lyre-secret"))).unwrap();
        assert_eq!(lyre, ("lyre-id".to_string(), Some("lyre-secret".to_string())));
        let missing = oauth_client_with(&g, &secrets, &clients, None).unwrap_err();
        assert_eq!(missing, NO_BUILTIN);
        assert!(needs_sign_in(&missing));
    }

    /// Only a drive on the built-in client says so in the settings file, and
    /// settings written before the field existed read as the person's own client.
    #[test]
    fn the_client_choice_is_kept_in_settings_without_any_secret() {
        let mut g = Account { id: "g1".into(), provider: Provider::GoogleDrive, nickname: String::new(), email: String::new(), options: BTreeMap::new(), builtin: false };
        assert!(!serde_json::to_string(&g).unwrap().contains("builtin"));
        g.builtin = true;
        let text = serde_json::to_string(&g).unwrap();
        assert!(text.contains("\"builtin\":true"), "{text}");
        let old: Account = serde_json::from_str(r#"{"id":"g1","provider":"GoogleDrive","nickname":"","email":"","options":{}}"#).unwrap();
        assert!(!old.builtin);
    }

    /// The repository is public: Lyre's own Google client is set at build time
    /// and must never be committed. This fails on a real client id or secret in
    /// any tracked file. The marks are split so this file does not match itself.
    #[test]
    fn no_google_client_credentials_are_committed() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let out = std::process::Command::new("git").args(["ls-files", "-z"]).current_dir(root).output();
        let Ok(out) = out.map(|o| o.stdout) else { return };
        let mut checked = 0;
        for name in out.split(|b| *b == 0).filter(|n| !n.is_empty()) {
            let path = root.join(String::from_utf8_lossy(name).as_ref());
            let Ok(bytes) = std::fs::read(&path) else { continue };
            checked += 1;
            assert!(!holds_google_credentials(&String::from_utf8_lossy(&bytes)), "{} holds a Google client id or secret", path.display());
        }
        assert!(checked > 0 || out.is_empty());
        // The check itself finds what it is for, and not the placeholders.
        let id = ["123456789012-", "abcdefghijklmnopqrstuvwxyz012345", ".apps.", "googleusercontent.com"].concat();
        assert!(holds_google_credentials(&format!("id = \"{id}\"")));
        assert!(holds_google_credentials(&["GOC", "SPX-abc"].concat()));
        assert!(!holds_google_credentials(&["123-abc", ".apps.", "googleusercontent.com"].concat()));
        assert!(!holds_google_credentials(&["...", ".apps.", "googleusercontent.com"].concat()));
    }

    fn holds_google_credentials(text: &str) -> bool {
        let secret_mark = ["GOC", "SPX-"].concat();
        let id_mark = [".apps.", "googleusercontent.com"].concat();
        text.contains(&secret_mark)
            || text.match_indices(&id_mark).any(|(at, _)| {
                // A real id is the project number, a dash and a long hash.
                let mut before: Vec<char> = text[..at].chars().rev().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
                before.reverse();
                let before: String = before.into_iter().collect();
                before.split_once('-').is_some_and(|(number, hash)| {
                    number.len() >= 6 && number.chars().all(|c| c.is_ascii_digit()) && hash.len() >= 20
                })
            })
    }
}
