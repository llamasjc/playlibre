//! Push notifications on phones: a friend request, a message, or news of a
//! followed game or creator, sent through Firebase Cloud Messaging to
//! Android and through Apple's push service to iPhones.
//!
//! | Variable | What |
//! | --- | --- |
//! | `PLAYLIBRE_FCM_KEY` | a Firebase service account key (the `.json` file) |
//! | `PLAYLIBRE_APNS_KEY` | an APNs auth key (the `.p8` file) |
//! | `PLAYLIBRE_APNS_KEY_ID`, `PLAYLIBRE_APNS_TEAM_ID` | its key id and Apple team id |
//! | `PLAYLIBRE_APNS_TOPIC` | the app's bundle id, `net.playlibre.app` if unset |
//! | `PLAYLIBRE_APNS_SANDBOX` | set for development builds of the app |

use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::failure::{Failure, bad, internal};
use crate::social::fresh;
use crate::{Db, now, verify};

/// Kinds of notification that go to phones.
const KINDS: [&str; 4] = ["friend", "message", "update", "new_game"];
/// Phones kept for each player.
const MAX_DEVICES: i64 = 10;
/// Sends going at once.
const AT_ONCE: usize = 32;

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS push_devices (
            token       TEXT PRIMARY KEY,
            player_id   TEXT NOT NULL,
            platform    TEXT NOT NULL,
            time        INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS push_devices_player ON push_devices(player_id);
        CREATE TABLE IF NOT EXISTS push_queue (
            seq         INTEGER PRIMARY KEY AUTOINCREMENT,
            player_id   TEXT NOT NULL,
            kind        TEXT NOT NULL,
            about       TEXT NOT NULL,
            text        TEXT NOT NULL,
            link        TEXT NOT NULL
        );",
    )
    .map_err(|e| format!("could not set up push notifications: {e}"))
}

/// Which phone a token is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PushPlatform {
    Android,
    Ios,
}

impl PushPlatform {
    fn word(self) -> &'static str {
        match self {
            PushPlatform::Android => "android",
            PushPlatform::Ios => "ios",
        }
    }
}

/// What the app sends to `POST /push` to get (or stop) notifications on a phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushDevice {
    pub player_id: String,
    pub platform: PushPlatform,
    pub token: String,
    /// `false` stops them.
    pub on: bool,
    pub time: i64,
    pub signature: String,
}

pub fn push_message(d: &PushDevice) -> Vec<u8> {
    format!(
        "playlibre push\n{}\n{}\n{}\n{}\n{}",
        d.player_id,
        d.platform.word(),
        d.token,
        u8::from(d.on),
        d.time
    )
    .into_bytes()
}

/// One notification as it went to a phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSent {
    pub platform: PushPlatform,
    pub token: String,
    pub text: String,
    pub link: String,
}

/// Where a Hub's push notifications go.
#[derive(Clone, Default)]
pub struct Push {
    fcm: Option<Arc<Fcm>>,
    apns: Option<Arc<Apns>>,
    /// Into a list instead, for tests.
    pub outbox: Option<Arc<Mutex<Vec<PushSent>>>>,
}

impl std::fmt::Debug for Push {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Push(fcm: {}, apns: {})", self.fcm.is_some(), self.apns.is_some())
    }
}

impl Push {
    /// The keys in `PLAYLIBRE_FCM_*` and `PLAYLIBRE_APNS_*`, if there are any.
    pub fn from_env() -> Result<Push, String> {
        let var =
            |name: &str| std::env::var(name).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let read = |name: &str, path: &str| {
            std::fs::read_to_string(path).map_err(|e| format!("could not read {name} ({path}): {e}"))
        };
        let fcm = match var("PLAYLIBRE_FCM_KEY") {
            Some(path) => Some(Arc::new(Fcm::new(&read("PLAYLIBRE_FCM_KEY", &path)?)?)),
            None => None,
        };
        let apns = match var("PLAYLIBRE_APNS_KEY") {
            Some(path) => Some(Arc::new(Apns::new(
                &read("PLAYLIBRE_APNS_KEY", &path)?,
                var("PLAYLIBRE_APNS_KEY_ID")
                    .ok_or("PLAYLIBRE_APNS_KEY_ID is needed with PLAYLIBRE_APNS_KEY")?,
                var("PLAYLIBRE_APNS_TEAM_ID")
                    .ok_or("PLAYLIBRE_APNS_TEAM_ID is needed with PLAYLIBRE_APNS_KEY")?,
                var("PLAYLIBRE_APNS_TOPIC").unwrap_or_else(|| "net.playlibre.app".to_owned()),
                var("PLAYLIBRE_APNS_SANDBOX").is_some(),
            )?)),
            None => None,
        };
        Ok(Push { fcm, apns, outbox: None })
    }

    /// For tests: every notification goes into the returned list.
    pub fn outbox() -> (Push, Arc<Mutex<Vec<PushSent>>>) {
        let list = Arc::new(Mutex::new(Vec::new()));
        (Push { outbox: Some(list.clone()), ..Push::default() }, list)
    }

    pub fn sends(&self) -> bool {
        self.fcm.is_some() || self.apns.is_some() || self.outbox.is_some()
    }

    fn takes(&self, platform: PushPlatform) -> bool {
        self.outbox.is_some()
            || match platform {
                PushPlatform::Android => self.fcm.is_some(),
                PushPlatform::Ios => self.apns.is_some(),
            }
    }

    pub(crate) fn said(&self) -> String {
        match (&self.fcm, &self.apns) {
            (None, None) => {
                "No push settings (PLAYLIBRE_FCM_KEY, PLAYLIBRE_APNS_KEY): phones get no notifications."
                    .into()
            }
            (fcm, apns) => format!(
                "Push notifications to {}.",
                [
                    fcm.as_ref().map(|f| format!("Android (Firebase {})", f.project)),
                    apns.as_ref().map(|a| format!("iPhone ({})", a.topic))
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" and ")
            ),
        }
    }
}

/// Queues `text` for `player_id`'s phones, if it is a kind that goes there
/// and they have any.
pub(crate) fn queue(db: &Connection, player_id: &str, kind: &str, about: &str, text: &str, link: &str) {
    if !KINDS.contains(&kind) {
        return;
    }
    let _ = db.execute(
        "INSERT INTO push_queue (player_id, kind, about, text, link)
         SELECT ?1, ?2, ?3, ?4, ?5 WHERE EXISTS (SELECT 1 FROM push_devices WHERE player_id = ?1)",
        params![player_id, kind, about, text, link],
    );
}

pub(crate) async fn change_device(
    State(db): State<Db>,
    State(push): State<Arc<Push>>,
    Json(d): Json<PushDevice>,
) -> Result<StatusCode, Failure> {
    if !verify(&d.player_id, &push_message(&d), &d.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    let token_ok = match d.platform {
        PushPlatform::Android => {
            (1..=4096).contains(&d.token.len())
                && d.token.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        }
        PushPlatform::Ios => {
            (64..=200).contains(&d.token.len()) && d.token.bytes().all(|b| b.is_ascii_hexdigit())
        }
    };
    if !token_ok {
        return Err(bad("that isn't a push token"));
    }
    let db = db.lock();
    fresh(&db, &d.player_id, "push", d.time)?;
    if !d.on {
        db.execute(
            "DELETE FROM push_devices WHERE token = ?1 AND player_id = ?2",
            params![d.token, d.player_id],
        )
        .map_err(internal)?;
        return Ok(StatusCode::NO_CONTENT);
    }
    if !push.takes(d.platform) {
        return Err((StatusCode::NOT_FOUND, "this Hub sends no notifications to that phone".into()));
    }
    db.execute(
        "INSERT OR REPLACE INTO push_devices (token, player_id, platform, time) VALUES (?1, ?2, ?3, ?4)",
        params![d.token, d.player_id, d.platform.word(), now()],
    )
    .map_err(internal)?;
    db.execute(
        "DELETE FROM push_devices WHERE player_id = ?1 AND token IN (
             SELECT token FROM push_devices WHERE player_id = ?1 ORDER BY time DESC LIMIT -1 OFFSET ?2)",
        params![d.player_id, MAX_DEVICES],
    )
    .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Sends what is queued, until the Hub stops. A Hub that sends nothing
/// forgets its phones and queue instead.
pub(crate) fn start(db: &Db, push: Arc<Push>) {
    if !push.sends() {
        let db = db.lock();
        let _ = db.execute_batch("DELETE FROM push_queue; DELETE FROM push_devices;");
        return;
    }
    let db = Arc::downgrade(db);
    let _ = std::thread::Builder::new().name("playlibre-push".into()).spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        runtime.block_on(run(db, push));
    });
}

struct Job {
    platform: PushPlatform,
    token: String,
    collapse: String,
    text: String,
    link: String,
}

async fn run(db: Weak<crate::store::Store>, push: Arc<Push>) {
    let client = match client() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("push notifications are off: {e}");
            return;
        }
    };
    loop {
        let Some(db) = db.upgrade() else { return };
        let jobs = take(&db.lock());
        if jobs.is_empty() {
            drop(db);
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        let mut sends = tokio::task::JoinSet::new();
        let mut dead = Vec::new();
        for job in jobs {
            if sends.len() >= AT_ONCE
                && let Some(Ok(Some(token))) = sends.join_next().await
            {
                dead.push(token);
            }
            let (push, client) = (push.clone(), client.clone());
            sends.spawn(async move { send(&push, &client, job).await });
        }
        while let Some(done) = sends.join_next().await {
            if let Ok(Some(token)) = done {
                dead.push(token);
            }
        }
        let db = db.lock();
        for token in dead {
            let _ = db.execute("DELETE FROM push_devices WHERE token = ?1", params![token]);
        }
    }
}

fn take(db: &Connection) -> Vec<Job> {
    let rows: Vec<(i64, String, String, String, String, String)> = db
        .prepare("SELECT seq, player_id, kind, about, text, link FROM push_queue ORDER BY seq LIMIT 200")
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    let Some(last) = rows.last().map(|r| r.0) else { return Vec::new() };
    let _ = db.execute("DELETE FROM push_queue WHERE seq <= ?1", params![last]);
    let mut jobs = Vec::new();
    for (_, player, kind, about, text, link) in rows {
        let devices: Vec<(String, String)> = db
            .prepare_cached("SELECT platform, token FROM push_devices WHERE player_id = ?1")
            .and_then(|mut s| {
                s.query_map(params![player], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        let collapse: String = format!("{kind}:{about}").chars().take(64).collect();
        for (platform, token) in devices {
            let platform = if platform == "ios" { PushPlatform::Ios } else { PushPlatform::Android };
            jobs.push(Job {
                platform,
                token,
                collapse: collapse.clone(),
                text: text.clone(),
                link: link.clone(),
            });
        }
    }
    jobs
}

/// Sends one; the token back if the phone is gone.
async fn send(push: &Push, client: &reqwest::Client, job: Job) -> Option<String> {
    if let Some(outbox) = &push.outbox {
        outbox.lock().unwrap().push(PushSent {
            platform: job.platform,
            token: job.token,
            text: job.text,
            link: job.link,
        });
        return None;
    }
    let result = match job.platform {
        PushPlatform::Android => match &push.fcm {
            Some(fcm) => fcm.send(client, &job).await,
            None => return None,
        },
        PushPlatform::Ios => match &push.apns {
            Some(apns) => apns.send(client, &job).await,
            None => return None,
        },
    };
    match result {
        Ok(()) => None,
        Err(Failed::Gone) => Some(job.token),
        Err(Failed::Other(e)) => {
            eprintln!("push notification not sent: {e}");
            None
        }
    }
}

enum Failed {
    Gone,
    Other(String),
}

impl From<reqwest::Error> for Failed {
    fn from(e: reqwest::Error) -> Failed {
        Failed::Other(e.to_string())
    }
}

fn client() -> Result<reqwest::Client, String> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let mut tls =
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())
}

fn b64(bytes: &[u8]) -> String {
    data_encoding::BASE64URL_NOPAD.encode(bytes)
}

fn pem(text: &str) -> Result<Vec<u8>, String> {
    let body: String = text
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .flat_map(|l| l.chars().filter(|c| !c.is_whitespace()))
        .collect();
    data_encoding::BASE64.decode(body.as_bytes()).map_err(|e| format!("not a PEM key: {e}"))
}

/// A signed token, made again before it runs out.
struct Kept(Mutex<Option<(String, Instant)>>);

impl Kept {
    fn get(&self, lasts: Duration) -> Option<String> {
        self.0.lock().unwrap().as_ref().filter(|(_, at)| at.elapsed() < lasts).map(|(t, _)| t.clone())
    }

    fn set(&self, token: &str) {
        *self.0.lock().unwrap() = Some((token.to_owned(), Instant::now()));
    }

    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

struct Fcm {
    project: String,
    email: String,
    key: ring::signature::RsaKeyPair,
    access: Kept,
}

impl Fcm {
    fn new(json: &str) -> Result<Fcm, String> {
        #[derive(Deserialize)]
        struct Account {
            project_id: String,
            client_email: String,
            private_key: String,
        }
        let a: Account = serde_json::from_str(json)
            .map_err(|e| format!("PLAYLIBRE_FCM_KEY isn't a service account key: {e}"))?;
        let key = ring::signature::RsaKeyPair::from_pkcs8(&pem(&a.private_key)?)
            .map_err(|e| format!("PLAYLIBRE_FCM_KEY has a bad private key: {e}"))?;
        Ok(Fcm { project: a.project_id, email: a.client_email, key, access: Kept(Mutex::new(None)) })
    }

    fn assertion(&self) -> Result<String, String> {
        let iat = now();
        let head = b64(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = b64(serde_json::json!({
            "iss": self.email,
            "scope": "https://www.googleapis.com/auth/firebase.messaging",
            "aud": "https://oauth2.googleapis.com/token",
            "iat": iat,
            "exp": iat + 3600,
        })
        .to_string()
        .as_bytes());
        let signed = format!("{head}.{claims}");
        let mut signature = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(
                &ring::signature::RSA_PKCS1_SHA256,
                &ring::rand::SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .map_err(|_| "could not sign for Firebase")?;
        Ok(format!("{signed}.{}", b64(&signature)))
    }

    async fn access_token(&self, client: &reqwest::Client) -> Result<String, Failed> {
        if let Some(token) = self.access.get(Duration::from_secs(50 * 60)) {
            return Ok(token);
        }
        let assertion = self.assertion().map_err(Failed::Other)?;
        let body =
            format!("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}");
        let answer = client
            .post("https://oauth2.googleapis.com/token")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let status = answer.status();
        let text = answer.text().await?;
        if !status.is_success() {
            return Err(Failed::Other(format!("Firebase sign-in: {status} {text}")));
        }
        let token = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["access_token"].as_str().map(str::to_owned))
            .ok_or_else(|| Failed::Other("Firebase sign-in gave no token".into()))?;
        self.access.set(&token);
        Ok(token)
    }

    async fn send(&self, client: &reqwest::Client, job: &Job) -> Result<(), Failed> {
        let access = self.access_token(client).await?;
        let body = serde_json::json!({
            "message": {
                "token": job.token,
                "notification": { "body": job.text },
                "data": { "link": job.link },
                "android": { "priority": "high", "notification": { "tag": job.collapse } },
            }
        });
        let answer = client
            .post(format!("https://fcm.googleapis.com/v1/projects/{}/messages:send", self.project))
            .bearer_auth(access)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let text = answer.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::UNAUTHORIZED {
            self.access.clear();
        }
        if status == reqwest::StatusCode::NOT_FOUND
            || text.contains("UNREGISTERED")
            || (status == reqwest::StatusCode::BAD_REQUEST && text.contains("registration token"))
        {
            return Err(Failed::Gone);
        }
        Err(Failed::Other(format!("Firebase: {status} {text}")))
    }
}

struct Apns {
    key: ring::signature::EcdsaKeyPair,
    key_id: String,
    team_id: String,
    topic: String,
    host: &'static str,
    jwt: Kept,
}

impl Apns {
    fn new(p8: &str, key_id: String, team_id: String, topic: String, sandbox: bool) -> Result<Apns, String> {
        let key = ring::signature::EcdsaKeyPair::from_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &pem(p8)?,
            &ring::rand::SystemRandom::new(),
        )
        .map_err(|e| format!("PLAYLIBRE_APNS_KEY isn't an APNs key: {e}"))?;
        let host = if sandbox { "api.sandbox.push.apple.com" } else { "api.push.apple.com" };
        Ok(Apns { key, key_id, team_id, topic, host, jwt: Kept(Mutex::new(None)) })
    }

    fn jwt(&self) -> Result<String, Failed> {
        if let Some(token) = self.jwt.get(Duration::from_secs(40 * 60)) {
            return Ok(token);
        }
        let head = b64(serde_json::json!({ "alg": "ES256", "kid": self.key_id }).to_string().as_bytes());
        let claims = b64(serde_json::json!({ "iss": self.team_id, "iat": now() }).to_string().as_bytes());
        let signed = format!("{head}.{claims}");
        let signature = self
            .key
            .sign(&ring::rand::SystemRandom::new(), signed.as_bytes())
            .map_err(|_| Failed::Other("could not sign for APNs".into()))?;
        let token = format!("{signed}.{}", b64(signature.as_ref()));
        self.jwt.set(&token);
        Ok(token)
    }

    async fn send(&self, client: &reqwest::Client, job: &Job) -> Result<(), Failed> {
        let body = serde_json::json!({
            "aps": { "alert": { "body": job.text }, "sound": "default" },
            "link": job.link,
        });
        let answer = client
            .post(format!("https://{}/3/device/{}", self.host, job.token))
            .version(reqwest::Version::HTTP_2)
            .bearer_auth(self.jwt()?)
            .header("apns-topic", &self.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-collapse-id", &job.collapse)
            .body(body.to_string())
            .send()
            .await?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let text = answer.text().await.unwrap_or_default();
        if status == reqwest::StatusCode::FORBIDDEN && text.contains("ExpiredProviderToken") {
            self.jwt.clear();
        }
        if status == reqwest::StatusCode::GONE
            || text.contains("BadDeviceToken")
            || text.contains("DeviceTokenNotForTopic")
        {
            return Err(Failed::Gone);
        }
        Err(Failed::Other(format!("APNs: {status} {text}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_tokens_for_firebase_and_apple() {
        let rng = ring::rand::SystemRandom::new();
        let ec = ring::signature::EcdsaKeyPair::generate_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            &rng,
        )
        .unwrap();
        let p8 = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            data_encoding::BASE64.encode(ec.as_ref())
        );
        let apns = Apns::new(&p8, "KEY".into(), "TEAM".into(), "net.playlibre.app".into(), false).unwrap();
        let Ok(jwt) = apns.jwt() else { panic!() };
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(data_encoding::BASE64URL_NOPAD.decode(parts[2].as_bytes()).unwrap().len(), 64);
        let public = ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            ring::signature::KeyPair::public_key(&apns.key).as_ref().to_vec(),
        );
        public
            .verify(
                format!("{}.{}", parts[0], parts[1]).as_bytes(),
                &data_encoding::BASE64URL_NOPAD.decode(parts[2].as_bytes()).unwrap(),
            )
            .unwrap();
        assert!(Fcm::new(r#"{"project_id":"p","client_email":"e","private_key":"nope"}"#).is_err());
    }
}
