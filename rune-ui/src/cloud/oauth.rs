//! Browser sign-in for the OAuth drives: Authorization Code with PKCE, answered
//! on a loopback address, then the provider's own API for who signed in and how
//! full the drive is.
//!
//! The person registers their own app ("client") with the provider; Lyre ships
//! no client of its own. Its id is kept in settings and its secret in the
//! keychain.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use oauth2::basic::BasicClient;
use oauth2::{
    AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, PkceCodeChallenge, RedirectUrl, RefreshToken,
    Scope, TokenResponse, TokenUrl,
};

use super::{Info, Provider};

/// Where a provider signs people in, and what Lyre asks for.
pub struct Endpoints {
    pub auth: &'static str,
    pub token: &'static str,
    pub scopes: &'static [&'static str],
    /// Extra query parameters the authorize URL needs for a refresh token.
    pub extra: &'static [(&'static str, &'static str)],
    /// The loopback host the provider accepts, and a fixed port where it
    /// will not take any port.
    pub host: &'static str,
    pub port: Option<u16>,
}

/// Dropbox matches redirect addresses exactly, port included, so it gets one.
pub const DROPBOX_PORT: u16 = 53682;

/// What a sign-in the browser refused comes back as.
pub const ACCESS_DENIED: &str = "Access was not allowed in the browser.";

/// A Google Workspace account whose administrator blocks apps of its users' own.
pub const ADMIN_POLICY: &str = "This account belongs to an organisation whose administrator does not allow apps like this one. Sign in with a personal Google account, or ask the administrator to allow it.";

/// An app set to Internal, which only accounts of its own organisation may use.
pub const ORG_INTERNAL: &str = "The app is limited to accounts of its own organisation. In Google Auth Platform, under Audience, make it External, then sign in again.";

/// Google lets a person untick the Drive permission; without it nothing can be read.
pub const NO_DRIVE_ACCESS: &str = "Google gave Lyre no access to your Drive files. Sign in again and, on the permissions screen, tick the box for your Google Drive files.";

/// Whether Google left out a scope Lyre asked for. Google lists what it granted
/// in the token answer; when it does not, the request stands as asked.
pub fn missing_scope(provider: Provider, granted: Option<&[String]>) -> bool {
    let (Some(e), Some(granted)) = (endpoints(provider), granted) else { return false };
    provider == Provider::GoogleDrive && !e.scopes.iter().all(|want| granted.iter().any(|g| g == want))
}

pub fn endpoints(provider: Provider) -> Option<Endpoints> {
    match provider {
        Provider::GoogleDrive => Some(Endpoints {
            auth: "https://accounts.google.com/o/oauth2/v2/auth",
            token: "https://oauth2.googleapis.com/token",
            scopes: &["https://www.googleapis.com/auth/drive"],
            // A refresh token is only handed out for offline access, and only
            // on a consent screen, so a second sign-in still gets one.
            extra: &[("access_type", "offline"), ("prompt", "consent")],
            host: "127.0.0.1",
            port: None,
        }),
        Provider::OneDrive => Some(Endpoints {
            auth: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            token: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            scopes: &["offline_access", "Files.ReadWrite.All", "User.Read"],
            extra: &[("prompt", "select_account")],
            host: "localhost",
            port: None,
        }),
        Provider::Dropbox => Some(Endpoints {
            auth: "https://www.dropbox.com/oauth2/authorize",
            token: "https://api.dropboxapi.com/oauth2/token",
            scopes: &[],
            extra: &[("token_access_type", "offline")],
            host: "localhost",
            port: Some(DROPBOX_PORT),
        }),
        _ => None,
    }
}

/// The address the browser is sent back to.
pub fn redirect_uri(e: &Endpoints, port: u16) -> String {
    format!("http://{}:{port}/", e.host)
}

/// A client with its authorize and token endpoints set.
type Client = oauth2::Client<
    oauth2::basic::BasicErrorResponse,
    oauth2::basic::BasicTokenResponse,
    oauth2::basic::BasicTokenIntrospectionResponse,
    oauth2::StandardRevocableToken,
    oauth2::basic::BasicRevocationErrorResponse,
    oauth2::EndpointSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointSet,
>;

fn client(
    e: &Endpoints,
    client_id: &str,
    secret: Option<&str>,
    redirect: Option<&str>,
) -> Result<Client, String> {
    let mut c = BasicClient::new(ClientId::new(client_id.trim().to_string()))
        .set_auth_uri(AuthUrl::new(e.auth.to_string()).map_err(|e| e.to_string())?)
        .set_token_uri(TokenUrl::new(e.token.to_string()).map_err(|e| e.to_string())?);
    if let Some(secret) = secret.map(str::trim).filter(|s| !s.is_empty()) {
        c = c.set_client_secret(ClientSecret::new(secret.to_string()));
    }
    if let Some(redirect) = redirect {
        c = c.set_redirect_uri(RedirectUrl::new(redirect.to_string()).map_err(|e| e.to_string())?);
    }
    Ok(c)
}

/// The page the browser opens, with the PKCE challenge and the state that the
/// answer must carry back.
pub fn authorize_url(
    provider: Provider,
    client_id: &str,
    redirect: &str,
    challenge: PkceCodeChallenge,
    state: CsrfToken,
) -> Result<String, String> {
    let e = endpoints(provider).ok_or("This drive does not sign in through the browser.")?;
    let c = client(&e, client_id, None, Some(redirect))?;
    let mut req = c
        .authorize_url(move || state)
        .add_scopes(e.scopes.iter().map(|s| Scope::new(s.to_string())))
        .set_pkce_challenge(challenge);
    for (k, v) in e.extra {
        req = req.add_extra_param(*k, *v);
    }
    Ok(req.url().0.to_string())
}

/// An HTTP agent that never follows redirects: a token endpoint that redirects
/// is not one to send a code or a secret to.
fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(30))
        .build()
}

/// What a finished sign-in hands back: the long-lived token to keep and what
/// the drive says about itself.
pub struct SignedIn {
    pub refresh_token: String,
    pub info: Info,
}

/// Sign in through the browser. Blocks the calling worker until the person
/// answers, the dialog is cancelled or ten minutes pass.
pub fn sign_in(
    provider: Provider,
    client_id: &str,
    client_secret: Option<&str>,
    cancel: Arc<AtomicBool>,
) -> Result<SignedIn, String> {
    let e = endpoints(provider).ok_or("This drive does not sign in through the browser.")?;
    let listener = TcpListener::bind(("127.0.0.1", e.port.unwrap_or(0)))
        .map_err(|err| format!("Lyre could not listen for the sign-in answer: {err}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = redirect_uri(&e, port);
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let state = CsrfToken::new_random();
    let expected = state.secret().clone();
    let url = authorize_url(provider, client_id, &redirect, challenge, state)?;
    super::open_url(&url).map_err(|err| format!("The browser could not be opened: {err}"))?;

    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(600);
    let code = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Sign-in cancelled.".into());
        }
        if Instant::now() > deadline {
            return Err("The sign-in took too long. Try again.".into());
        }
        match listener.accept() {
            Ok((stream, _)) => match answer(stream, &expected) {
                Some(result) => break result?,
                // A favicon request or a stray connection: keep waiting.
                None => continue,
            },
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(err) => return Err(err.to_string()),
        }
    };
    let c = client(&e, client_id, client_secret, Some(&redirect))?;
    let token = c
        .exchange_code(AuthorizationCode::new(code))
        .set_pkce_verifier(verifier)
        .request(&agent())
        .map_err(token_error)?;
    let granted: Option<Vec<String>> = token.scopes().map(|v| v.iter().map(|s| s.to_string()).collect());
    if missing_scope(provider, granted.as_deref()) {
        return Err(NO_DRIVE_ACCESS.into());
    }
    let refresh = token
        .refresh_token()
        .map(|t| t.secret().clone())
        .ok_or("The service did not allow offline access, so Lyre could not stay signed in.")?;
    let info = about(provider, token.access_token().secret())?;
    Ok(SignedIn { refresh_token: refresh, info })
}

/// Read one request on the loopback address. `None` is a request that is not
/// the sign-in answer; otherwise the code, or why there is none.
fn answer(stream: TcpStream, expected_state: &str) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let target = line.split_whitespace().nth(1)?.to_string();
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let params = parse_query(query);
    let get = |k: &str| params.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    let result = if let Some(err) = get("error") {
        Err(match err.as_str() {
            "access_denied" => ACCESS_DENIED.to_string(),
            "admin_policy_enforced" => ADMIN_POLICY.to_string(),
            "org_internal" => ORG_INTERNAL.to_string(),
            other => format!("The service said: {other}"),
        })
    } else if let Some(code) = get("code") {
        if get("state").as_deref() == Some(expected_state) {
            Ok(code)
        } else {
            Err("The sign-in answer did not match this request.".to_string())
        }
    } else {
        // Drain the rest of a stray request and tell it nothing is here.
        let mut stream = reader.into_inner();
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return None;
    };
    let (title, body) = match &result {
        Ok(_) => ("Signed in", "You can close this tab and go back to Lyre."),
        Err(_) => ("Sign-in did not finish", "Go back to Lyre to try again."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Lyre</title>\
         <body style=\"font-family:'Segoe UI Variable','Segoe UI',system-ui,sans-serif;display:grid;place-items:center;height:90vh;margin:0;background:#f3f3f3;color:#1b1b1b\">\
         <div style=\"text-align:center\"><h1 style=\"font-weight:600;font-size:28px\">{title}</h1><p style=\"font-size:15px;color:#484848\">{body}</p></div>"
    );
    let mut stream = reader.into_inner();
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    Some(result)
}

/// Split and percent-decode a query string.
fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn token_error<RE: std::error::Error + 'static, T: oauth2::ErrorResponse + 'static>(
    e: oauth2::RequestTokenError<RE, T>,
) -> String {
    match e {
        oauth2::RequestTokenError::ServerResponse(r) => {
            let text = serde_json::to_value(&r)
                .ok()
                .and_then(|v| {
                    let code = v.get("error")?.as_str()?.to_string();
                    let desc = v.get("error_description").and_then(|d| d.as_str()).unwrap_or("");
                    Some(if desc.is_empty() { code } else { format!("{code}: {desc}") })
                })
                .unwrap_or_else(|| "the service refused".into());
            if text.starts_with("invalid_grant") {
                super::SIGNED_OUT.into()
            } else if text.starts_with("invalid_client") || text.starts_with("unauthorized_client") {
                format!("The app registration was refused ({text}). Check the client ID and secret.")
            } else {
                format!("Sign-in failed: {text}")
            }
        }
        oauth2::RequestTokenError::Request(e) => format!("Could not reach the sign-in service: {e}"),
        other => format!("Sign-in failed: {other}"),
    }
}

/// Trade the kept token for a short-lived one. A service that rotates its
/// tokens may hand a new long-lived one back, which the caller keeps.
pub fn refresh(
    provider: Provider,
    client_id: &str,
    secret: Option<&str>,
    refresh_token: &str,
) -> Result<(String, Option<String>), String> {
    let e = endpoints(provider).ok_or("This drive does not sign in through the browser.")?;
    let c = client(&e, client_id, secret, None)?;
    let rt = RefreshToken::new(refresh_token.to_string());
    let token = c.exchange_refresh_token(&rt).request(&agent()).map_err(token_error)?;
    let rotated = token
        .refresh_token()
        .map(|t| t.secret().clone())
        .filter(|t| t != refresh_token);
    Ok((token.access_token().secret().clone(), rotated))
}

/// Who is signed in and how full the drive is, from the provider's own API.
pub fn about(provider: Provider, access_token: &str) -> Result<Info, String> {
    let agent = agent();
    let bearer = format!("Bearer {access_token}");
    let json = |r: Result<ureq::Response, ureq::Error>| -> Result<serde_json::Value, String> {
        match r {
            Ok(r) => r.into_json().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                Err(api_error(code, &body))
            }
            Err(e) => Err(format!("Could not reach the service: {e}")),
        }
    };
    let num = |v: Option<&serde_json::Value>| -> Option<u64> {
        let v = v?;
        v.as_u64().or_else(|| v.as_str()?.parse().ok())
    };
    match provider {
        Provider::GoogleDrive => {
            let v = json(
                agent
                    .get("https://www.googleapis.com/drive/v3/about")
                    .query("fields", "user(emailAddress),storageQuota(limit,usage)")
                    .set("Authorization", &bearer)
                    .call(),
            )?;
            Ok(Info {
                email: v.pointer("/user/emailAddress").and_then(|e| e.as_str()).map(str::to_string),
                used: num(v.pointer("/storageQuota/usage")),
                total: num(v.pointer("/storageQuota/limit")),
            })
        }
        Provider::OneDrive => {
            let drive = json(
                agent
                    .get("https://graph.microsoft.com/v1.0/me/drive")
                    .set("Authorization", &bearer)
                    .call(),
            )?;
            let me = json(
                agent
                    .get("https://graph.microsoft.com/v1.0/me")
                    .query("$select", "mail,userPrincipalName")
                    .set("Authorization", &bearer)
                    .call(),
            )
            .unwrap_or_default();
            let email = me
                .get("mail")
                .and_then(|m| m.as_str())
                .or_else(|| me.get("userPrincipalName").and_then(|m| m.as_str()))
                .map(str::to_string);
            Ok(Info { email, used: num(drive.pointer("/quota/used")), total: num(drive.pointer("/quota/total")) })
        }
        Provider::Dropbox => {
            let acct = json(
                agent
                    .post("https://api.dropboxapi.com/2/users/get_current_account")
                    .set("Authorization", &bearer)
                    .set("Content-Type", "application/json")
                    .send_string("null"),
            )?;
            let space = json(
                agent
                    .post("https://api.dropboxapi.com/2/users/get_space_usage")
                    .set("Authorization", &bearer)
                    .set("Content-Type", "application/json")
                    .send_string("null"),
            )
            .unwrap_or_default();
            Ok(Info {
                email: acct.get("email").and_then(|e| e.as_str()).map(str::to_string),
                used: num(space.get("used")),
                total: num(space.pointer("/allocation/allocated")),
            })
        }
        _ => Ok(Info::default()),
    }
}

fn api_error(code: u16, body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    if code == 403 && (lower.contains("has not been used") || lower.contains("is disabled") || lower.contains("service_disabled")) {
        "The Google Drive API is not enabled for your Google Cloud project. Enable it, wait a minute and retry.".into()
    } else if code == 401 {
        super::SIGNED_OUT.into()
    } else {
        format!("The service answered {code}.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(url: &str) -> Vec<(String, String)> {
        parse_query(url.split_once('?').unwrap().1)
    }

    #[test]
    fn the_google_authorize_url_asks_for_offline_drive_access_with_pkce() {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let expected_challenge = challenge.as_str().to_string();
        let url = authorize_url(
            Provider::GoogleDrive,
            "123-abc.apps.googleusercontent.com",
            "http://127.0.0.1:51234/",
            challenge,
            CsrfToken::new("st4te".into()),
        )
        .unwrap();
        assert!(url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?"));
        let p = params(&url);
        let get = |k: &str| p.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!(get("response_type"), Some("code"));
        assert_eq!(get("client_id"), Some("123-abc.apps.googleusercontent.com"));
        assert_eq!(get("redirect_uri"), Some("http://127.0.0.1:51234/"));
        assert_eq!(get("scope"), Some("https://www.googleapis.com/auth/drive"));
        assert_eq!(get("state"), Some("st4te"));
        assert_eq!(get("code_challenge_method"), Some("S256"));
        assert_eq!(get("code_challenge"), Some(expected_challenge.as_str()));
        assert_eq!(get("access_type"), Some("offline"));
        assert_eq!(get("prompt"), Some("consent"));
        // The verifier never leaves the machine before the code exchange.
        assert!(!url.contains(verifier.secret()));
    }

    #[test]
    fn the_challenge_is_the_s256_of_the_verifier() {
        use base64_check::*;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        assert_eq!(challenge.as_str(), s256(verifier.secret()));
        assert!((43..=128).contains(&verifier.secret().len()));
    }

    /// RFC 7636 appendix B, computed independently of the oauth2 crate.
    mod base64_check {
        pub fn s256(verifier: &str) -> String {
            let digest = sha256(verifier.as_bytes());
            b64url(&digest)
        }

        fn b64url(bytes: &[u8]) -> String {
            const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
                for i in 0..=chunk.len() {
                    out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
                }
            }
            out
        }

        fn sha256(data: &[u8]) -> [u8; 32] {
            const K: [u32; 64] = [
                0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
                0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
                0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
                0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
                0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
                0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
                0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
                0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
            ];
            let mut h: [u32; 8] = [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
            ];
            let mut msg = data.to_vec();
            let bits = (data.len() as u64) * 8;
            msg.push(0x80);
            while msg.len() % 64 != 56 {
                msg.push(0);
            }
            msg.extend_from_slice(&bits.to_be_bytes());
            for block in msg.chunks(64) {
                let mut w = [0u32; 64];
                for i in 0..16 {
                    w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
                }
                for i in 16..64 {
                    let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                    let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                    w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
                }
                let mut v = h;
                for i in 0..64 {
                    let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
                    let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
                    let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
                    let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
                    let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
                    let t2 = s0.wrapping_add(maj);
                    v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
                }
                for (a, b) in h.iter_mut().zip(v) {
                    *a = a.wrapping_add(b);
                }
            }
            let mut out = [0u8; 32];
            for (i, word) in h.iter().enumerate() {
                out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
            }
            out
        }

        #[test]
        fn rfc7636_vector() {
            assert_eq!(s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        }
    }

    #[test]
    fn dropbox_and_onedrive_ask_for_refresh_tokens() {
        let (c, _) = PkceCodeChallenge::new_random_sha256();
        let url = authorize_url(Provider::Dropbox, "app", &format!("http://localhost:{DROPBOX_PORT}/"), c, CsrfToken::new("s".into())).unwrap();
        assert!(params(&url).contains(&("token_access_type".into(), "offline".into())));
        let (c, _) = PkceCodeChallenge::new_random_sha256();
        let url = authorize_url(Provider::OneDrive, "app", "http://localhost:4000/", c, CsrfToken::new("s".into())).unwrap();
        let scope = params(&url).into_iter().find(|(k, _)| k == "scope").unwrap().1;
        assert!(scope.split(' ').any(|s| s == "offline_access"));
        assert!(authorize_url(Provider::WebDav, "x", "http://127.0.0.1:1/", PkceCodeChallenge::new_random_sha256().0, CsrfToken::new("s".into())).is_err());
    }

    #[test]
    fn the_loopback_answer_checks_the_state() {
        let serve = |path: &'static str| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let client = std::thread::spawn(move || {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut reply = String::new();
                let _ = std::io::Read::read_to_string(&mut s, &mut reply);
                reply
            });
            let (stream, _) = listener.accept().unwrap();
            let got = answer(stream, "good");
            (got, client.join().unwrap())
        };
        let (got, reply) = serve("/?state=good&code=4%2F0Ab%2Bx");
        assert_eq!(got, Some(Ok("4/0Ab+x".to_string())));
        assert!(reply.contains("Signed in"));
        let (got, _) = serve("/?state=evil&code=abc");
        assert!(matches!(got, Some(Err(_))));
        let (got, _) = serve("/?error=access_denied&state=good");
        assert_eq!(got, Some(Err(ACCESS_DENIED.into())));
        let (got, _) = serve("/?error=admin_policy_enforced&state=good");
        assert_eq!(got, Some(Err(ADMIN_POLICY.into())));
        let (got, _) = serve("/?error=org_internal&state=good");
        assert_eq!(got, Some(Err(ORG_INTERNAL.into())));
        let (got, reply) = serve("/favicon.ico");
        assert_eq!(got, None);
        assert!(reply.starts_with("HTTP/1.1 404"));
    }

    /// Google lets a person untick the Drive box on its permissions screen and
    /// still hands a token back; that token reads nothing, so it is refused.
    #[test]
    fn a_google_sign_in_without_the_drive_scope_is_refused() {
        let drive = "https://www.googleapis.com/auth/drive".to_string();
        let openid = "openid".to_string();
        assert!(missing_scope(Provider::GoogleDrive, Some(std::slice::from_ref(&openid))));
        assert!(missing_scope(Provider::GoogleDrive, Some(&[])));
        assert!(!missing_scope(Provider::GoogleDrive, Some(&[openid, drive])));
        // No list means the scopes stand as asked.
        assert!(!missing_scope(Provider::GoogleDrive, None));
        // Microsoft names its scopes differently in the answer; it is not checked.
        assert!(!missing_scope(Provider::OneDrive, Some(&[])));
    }
}
