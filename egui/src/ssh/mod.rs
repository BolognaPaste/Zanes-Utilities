//! One independent SSH transport per tab. No passwords, key contents or terminal history in preferences.
pub mod files;
use russh::{
    ChannelMsg,
    client::{self, KeyboardInteractiveAuthResponse as Challenge},
    keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use zeroize::Zeroizing;

pub const LIMIT: usize = 6;
pub type Secret = Zeroizing<String>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key: Option<PathBuf>,
}
impl Profile {
    pub fn validate(&self) -> std::result::Result<(), String> {
        let valid_start = self.host.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric() || b == b':');
        if !valid_start || self.host.len() > 252 || !self.host.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:%-".contains(&b)) {
            return Err("Enter a host name or IP address without a protocol or port.".into());
        }
        if self.port == 0 {
            return Err("Enter a port from 1 to 65535.".into());
        }
        if self.user.trim().is_empty() || self.user.len() > 128 || self.user.chars().any(char::is_control) {
            return Err("Enter your user name on this server.".into());
        }
        if let Some(path) = &self.key
            && !path.is_absolute()
        {
            return Err("Choose a private key file.".into());
        }
        Ok(())
    }
    pub fn endpoint(&self) -> String {
        let host = self.host.to_ascii_lowercase();
        if host.contains(':') { format!("[{host}]:{}", self.port) } else { format!("{host}:{}", self.port) }
    }
    pub fn label(&self) -> String {
        format!("{}@{}", self.user, if self.port == 22 { self.host.clone() } else { self.endpoint() })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub profiles: Vec<Profile>,
    pub known: BTreeMap<String, String>,
    pub font: u8,
}
impl Default for Preferences {
    fn default() -> Self {
        Self { profiles: vec![], known: BTreeMap::new(), font: 14 }
    }
}
#[derive(PartialEq, Debug)]
pub enum Trust {
    New,
    Match,
    Changed,
}
impl Preferences {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn remember(&mut self, p: Profile) {
        self.profiles.retain(|s| s.user != p.user || s.endpoint() != p.endpoint());
        self.profiles.insert(0, p);
        self.profiles.truncate(30);
    }
    pub fn trust(&self, endpoint: &str, fp: &str) -> Trust {
        match self.known.get(endpoint) {
            None => Trust::New,
            Some(saved) if saved == fp => Trust::Match,
            _ => Trust::Changed,
        }
    }
}

pub enum Event {
    Verify { algorithm: String, fp: String, answer: oneshot::Sender<bool> },
    Challenge { heading: String, prompts: Vec<(String, bool)>, answer: oneshot::Sender<Vec<Secret>> },
    Ready,
    Output(Vec<u8>),
    Files(std::result::Result<files::Listing, String>),
    Progress(String),
    End(String),
}
pub enum Input {
    Data(Vec<u8>),
    Resize(u16, u16),
}
pub struct Session {
    pub events: mpsc::Receiver<Event>,
    pub input: mpsc::Sender<Input>,
    pub files: mpsc::Sender<files::Request>,
    _stop: oneshot::Sender<()>,
}
impl Session {
    pub fn start(profile: Profile, secret: Secret, mut lock: watch::Receiver<u64>) -> std::result::Result<Self, String> {
        profile.validate()?;
        if secret.len() > 4096 {
            return Err("The password or passphrase is too long.".into());
        }
        if profile.key.is_none() && secret.is_empty() {
            return Err("Enter your password.".into());
        }
        let (tx, events) = mpsc::channel(128);
        let (input, keys) = mpsc::channel(128);
        let (files, requests) = mpsc::channel(1);
        let (stop, closed) = oneshot::channel();
        std::thread::Builder::new()
            .name("SSH".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = tx.blocking_send(Event::End(e.to_string()));
                        return;
                    }
                };
                rt.block_on(async {
                    tokio::select! {
                        biased;
                        _=lock.changed()=>{},
                        _=closed=>{},
                        result=connect(profile,secret,tx.clone(),keys,requests)=>{
                            let msg=result.err().map(|e|format!("Connection ended. {e}")).unwrap_or_else(||"Session ended.".into());
                            let _=tx.send(Event::End(msg)).await;
                        }
                    }
                });
                rt.shutdown_timeout(Duration::from_millis(250));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { events, input, files, _stop: stop })
    }
}

struct Verifier(mpsc::Sender<Event>);
impl client::Handler for Verifier {
    type Error = russh::Error;
    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> std::result::Result<bool, Self::Error> {
        let key = key.public_key();
        let (answer, rx) = oneshot::channel();
        let event = Event::Verify { algorithm: key.algorithm().to_string(), fp: key.fingerprint(HashAlg::Sha256).to_string(), answer };
        if self.0.send(event).await.is_err() {
            return Ok(false);
        }
        Ok(matches!(timeout(Duration::from_secs(120), rx).await, Ok(Ok(true))))
    }
}
type Client = client::Handle<Verifier>;

async fn authenticate(client: &mut Client, profile: &Profile, secret: Secret, tx: &mpsc::Sender<Event>) -> Result<()> {
    let user = &profile.user;
    let ok = if let Some(path) = &profile.key {
        use tokio::io::AsyncReadExt;
        let file = tokio::fs::File::open(path).await?;
        if !file.metadata().await?.is_file() {
            return Err("Select a private key file.".into());
        }
        let mut text = Secret::default();
        file.take(65537).read_to_string(&mut text).await?;
        if text.len() > 65536 {
            return Err("Private key files must be 64 KiB or smaller.".into());
        }
        let key = tokio::task::spawn_blocking(move || keys::decode_secret_key(&text, (!secret.is_empty()).then_some(secret.as_str())))
            .await?
            .map_err(|_| "Could not open the private key. Check the file and passphrase.")?;
        let hash = client.best_supported_rsa_hash().await?.flatten();
        client.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash)).await?.success()
    } else {
        client.authenticate_password(user, secret.to_string()).await?.success()
    };
    if ok {
        return Ok(());
    }
    let mut step = client.authenticate_keyboard_interactive_start(user, None::<String>).await?;
    loop {
        match step {
            Challenge::Success => return Ok(()),
            Challenge::Failure { .. } => return Err("Sign-in failed. Check your user name and authentication method.".into()),
            Challenge::InfoRequest { name, instructions, prompts } => {
                if prompts.len() > 12 {
                    return Err("Too many sign-in prompts.".into());
                }
                let replies = if prompts.is_empty() {
                    vec![]
                } else {
                    let (answer, rx) = oneshot::channel();
                    let prompts = prompts.into_iter().map(|p| (p.prompt, p.echo)).collect();
                    tx.send(Event::Challenge { heading: format!("{name}\n{instructions}"), prompts, answer })
                        .await
                        .map_err(|_| "Closed")?;
                    timeout(Duration::from_secs(120), rx).await??.iter().map(|s| s.to_string()).collect()
                };
                step = client.authenticate_keyboard_interactive_respond(replies).await?;
            }
        }
    }
}
async fn connect(
    profile: Profile,
    secret: Secret,
    tx: mpsc::Sender<Event>,
    mut input: mpsc::Receiver<Input>,
    requests: mpsc::Receiver<files::Request>,
) -> Result<()> {
    let config = client::Config { keepalive_interval: Some(Duration::from_secs(15)), keepalive_max: 3, ..Default::default() };
    let socket = timeout(Duration::from_secs(20), tokio::net::TcpStream::connect((profile.host.as_str(), profile.port))).await??;
    let mut client = timeout(Duration::from_secs(145), client::connect_stream(Arc::new(config), socket, Verifier(tx.clone()))).await??;
    timeout(Duration::from_secs(150), authenticate(&mut client, &profile, secret, &tx)).await??;
    let mut channel = timeout(Duration::from_secs(20), async {
        let mut ch = client.channel_open_session().await?;
        ch.request_pty(true, "xterm-256color", 80, 24, 0, 0, &[]).await?;
        acknowledge(&mut ch, &tx).await?;
        ch.request_shell(true).await?;
        acknowledge(&mut ch, &tx).await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(ch)
    })
    .await??;
    if tx.send(Event::Ready).await.is_err() {
        return Ok(());
    }
    let transfers = files::serve(&client, requests, &tx);
    tokio::pin!(transfers);
    loop {
        tokio::select! {
            _=&mut transfers=>break,
            key=input.recv()=>match key{
                Some(Input::Data(bytes))=>channel.data_bytes(bytes).await?,
                Some(Input::Resize(cols,rows))=>channel.window_change(cols.into(),rows.into(),0,0).await?,
                None=>break,
            },
            msg=channel.wait()=>match msg{
                Some(ChannelMsg::Data{data}|ChannelMsg::ExtendedData{data,..})=>{
                    if tx.send(Event::Output(data.to_vec())).await.is_err(){break}
                }
                Some(ChannelMsg::ExitStatus{exit_status}) if exit_status!=0=>return Err(format!("Shell exited with status {exit_status}.").into()),
                None|Some(ChannelMsg::Close|ChannelMsg::Eof)=>break,
                _=>{}
            }
        }
    }
    Ok(())
}
async fn acknowledge(channel: &mut russh::Channel<client::Msg>, tx: &mpsc::Sender<Event>) -> Result<()> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                let _ = tx.send(Event::Output(data.to_vec())).await;
            }
            None | Some(ChannelMsg::Close | ChannelMsg::Eof | ChannelMsg::Failure) => {
                return Err("The server refused a terminal or shell.".into());
            }
            _ => {}
        }
    }
}
