//! GameMonetize catalog and player policy, shared by the app and the player process.
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
    time::{Duration, Instant},
};
use url::Url;
pub const CATEGORIES: &[&str] = &[
    "All",
    ".IO",
    "2 Player",
    "3D",
    "Action",
    "Adventure",
    "Arcade",
    "Clicker",
    "Cooking",
    "Hypercasual",
    "Multiplayer",
    "Puzzle",
    "Racing",
    "Shooting",
    "Soccer",
    "Sports",
    "Stickman",
];
const AD_HOSTS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adservice.google.com",
    "imasdk.googleapis.com",
    "2mdn.net",
    "adnxs.com",
    "adsrvr.org",
    "amazon-adsystem.com",
    "criteo.com",
    "criteo.net",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "casalemedia.com",
    "indexww.com",
    "taboola.com",
    "outbrain.com",
    "adinplay.com",
    "moatads.com",
    "adsafeprotected.com",
    "teads.tv",
    "smartadserver.com",
    "lijit.com",
    "sharethrough.com",
    "33across.com",
    "bidswitch.net",
    "media.net",
    "yieldmo.com",
    "connatix.com",
    "spotx.tv",
    "springserve.com",
    "advertising.com",
    "adform.net",
    "adcolony.com",
    "applovin.com",
    "unityads.unity3d.com",
    "gadsme.com",
    "a-mo.net",
    "servedbyadbutler.com",
    "adsco.re",
    "exoclick.com",
    "popads.net",
    "propellerads.com",
];
pub const COOLMATH: &str = "https://www.coolmathgames.com/";
const COMPANY: &str = "Adult-Puzzles.com";
const TTL: Duration = Duration::from_secs(30 * 60);

static BLOCKED_TITLES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)card[\s-]*match|match(ing)?[\s-]*(the[\s-]*|all[\s-]*|two[\s-]*|same[\s-]*)?cards?\b|memory[\s-]*(card|match|game)|cards?[\s-]*memory|pairs?[\s-]*(card|match)|match[\s-]*pairs?").unwrap()
});
static BLOCKED_TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)card[\s-]*match|memory[\s-]*card|matching[\s-]*cards?").unwrap());
static BLOCKED_GAMES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(chips bakery simulator|box press puzzle|dragon ball super|adult-puzzles|goofy|pinocchio|ninja turtles|mowgli|smurfs|south park|donald duck|baby shark|winnie pooh|minions|heroes of might and magic|futurama|kim kardashian|little baby bum)\b").unwrap()
});
static ADULT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\badult\b|\b18\+|\bnsfw\b|\bsexy?\b|\bporn|\berotic").unwrap());
static PLAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)^https://html5\.gamemonetize\.co/[a-z0-9]{8,64}/?$").unwrap());
static THUMB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)^https://img\.gamemonetize\.com/[a-z0-9_/.-]+$").unwrap());
static COOLMATH_HOST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^([a-z0-9-]+\.)*(coolmathgames|coolmath-games|coolmath|coolmath4kids)\.com$").unwrap());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Preferences {
    pub category: String,
    pub block_ads: bool,
    pub adult: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self { category: "All".into(), block_ads: true, adult: false }
    }
}
impl Preferences {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

pub fn ad_url(url: &str) -> bool {
    let Ok(u) = Url::parse(url) else { return false };
    let Some(host) = u.host_str() else { return false };
    let mut h = host.trim_end_matches('.');
    loop {
        if AD_HOSTS.contains(&h) {
            return true;
        }
        let Some((_, suffix)) = h.split_once('.') else { return false };
        h = suffix;
    }
}
pub fn allowed(url: &str, coolmath: bool) -> bool {
    if !coolmath {
        return PLAY.is_match(url);
    }
    Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
            && u.host_str().is_some_and(|h| COOLMATH_HOST.is_match(h))
    })
}

fn decode(text: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)&(#x?[0-9a-f]+|[a-z]+);").unwrap());
    ENTITY
        .replace_all(text, |caps: &regex::Captures| {
            match caps[1].to_ascii_lowercase().as_str() {
                "amp" => "&",
                "lt" => "<",
                "gt" => ">",
                "quot" => "\"",
                "apos" => "'",
                "nbsp" => " ",
                "mdash" => "—",
                "ndash" => "–",
                "rsquo" => "’",
                "lsquo" => "‘",
                "ldquo" => "“",
                "rdquo" => "”",
                "hellip" => "…",
                s if s.starts_with('#') => {
                    let n = if let Some(hex) = s.strip_prefix("#x") { u32::from_str_radix(hex, 16) } else { s[1..].parse() };
                    return n.ok().and_then(char::from_u32).filter(|c| *c != '\0').map(|c| c.to_string()).unwrap_or_default();
                }
                _ => &caps[0],
            }
            .to_owned()
        })
        .into_owned()
}
fn plain(s: &str, max: usize) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]*>").unwrap());
    let text = decode(&TAG.replace_all(&decode(s), " "));
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}
#[derive(Debug, Clone)]
pub struct Game {
    pub title: String,
    pub url: String,
    pub thumb: String,
    pub category: String,
    pub tags: Vec<String>,
    pub desc: String,
    pub how: String,
    pub adult: bool,
    pub size: [u32; 2],
}
impl Game {
    pub fn matches(&self, query: &str, adult: bool) -> bool {
        (adult || !self.adult)
            && (query.is_empty()
                || format!("{} {} {}", self.title, self.category, self.tags.join(" "))
                    .to_lowercase()
                    .contains(&query.trim().to_lowercase()))
    }
}
pub fn parse(bytes: &[u8], force_adult: bool) -> Result<Vec<Game>, String> {
    let rows: Vec<Value> = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .map_err(|_| "GameMonetize sent an unreadable game list.")?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let get = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or_default();
            let url = get("url");
            let thumb = get("thumb");
            if !allowed(url, false) || !THUMB.is_match(thumb) || thumb.split('/').any(|p| p == "..") {
                return None;
            }
            let title = plain(get("title"), 100);
            let tags = get("tags");
            if title.is_empty() || BLOCKED_TITLES.is_match(&title) || BLOCKED_GAMES.is_match(&title) || BLOCKED_TAGS.is_match(tags) {
                return None;
            }
            let category = plain(get("category"), 40);
            let adult = force_adult || ADULT.is_match(&format!("{tags} {category} {title}"));
            let dim = |key: &str, default| {
                row[key]
                    .as_f64()
                    .or_else(|| get(key).parse().ok())
                    .map(|n| n.round() as u32)
                    .filter(|n| (200..=4000).contains(n))
                    .unwrap_or(default)
            };
            Some(Game {
                title,
                url: url.into(),
                thumb: thumb.into(),
                category,
                tags: tags.split(',').map(|t| plain(t, 30)).filter(|t| !t.is_empty()).take(8).collect(),
                desc: plain(get("description"), 400),
                how: plain(get("instructions"), 300),
                adult,
                size: [dim("width", 800), dim("height", 600)],
            })
        })
        .take(100)
        .collect())
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder().max_redirects(0).http_status_as_error(false).timeout_global(Some(Duration::from_secs(20))).build(),
    )
}

fn fetch(agent: &ureq::Agent, category: &str, company: &str) -> Result<Vec<Game>, String> {
    let mut url = Url::parse_with_params(
        "https://gamemonetize.com/rssfeed.php",
        [("format", "json"), ("category", category), ("type", "html5"), ("popularity", "newest"), ("company", company), ("amount", "100")],
    )
    .unwrap();
    for _ in 0..4 {
        if url.scheme() != "https"
            || !matches!(url.host_str(), Some("gamemonetize.com" | "rss.gamemonetize.com"))
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("Unexpected game list redirect.".into());
        }
        let mut res = agent
            .get(url.as_str())
            .header("Accept", "application/json")
            .header("User-Agent", "ZanesUtilities/1.0 (web games list)")
            .call()
            .map_err(|e| format!("Could not load GameMonetize. {e}"))?;
        if res.status().is_redirection() {
            url = res
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| url.join(v).ok())
                .ok_or("Invalid game list redirect.")?;
            continue;
        }
        if !res.status().is_success() {
            return Err(format!("GameMonetize answered HTTP {}.", res.status()));
        }
        let bytes = res.body_mut().with_config().limit(10_000_000).read_to_vec().map_err(|e| e.to_string())?;
        return parse(&bytes, company == COMPANY);
    }
    Err("Too many game list redirects.".into())
}

#[derive(Default)]
pub struct Catalog {
    cache: HashMap<(String, bool), (Instant, Vec<Game>)>,
}
impl Catalog {
    fn feed(&mut self, category: &str, adult: bool, refresh: bool) -> Result<Vec<Game>, String> {
        let key = (category.to_owned(), adult);
        if !refresh
            && let Some((when, games)) = self.cache.get(&key)
            && when.elapsed() < TTL
        {
            return Ok(games.clone());
        }
        let games = fetch(&agent(), category, if adult { COMPANY } else { "All" })?;
        self.cache.insert(key, (Instant::now(), games.clone()));
        Ok(games)
    }
    pub fn list(&mut self, prefs: &Preferences, refresh: bool) -> (Vec<Game>, Option<String>) {
        let cat = if CATEGORIES.contains(&prefs.category.as_str()) { prefs.category.as_str() } else { "All" };
        let mut games = parse(include_bytes!("web_games/featured.json"), false).expect("bundled games");
        games.retain(|g| cat == "All" || g.category == cat);
        let mut seen: HashSet<_> = games.iter().map(|g| g.url.trim_end_matches('/').to_lowercase()).collect();
        let mut warning = None;
        for adult in [false, true] {
            if adult && !prefs.adult {
                break;
            }
            match self.feed(if adult { "All" } else { cat }, adult, refresh) {
                Ok(more) => games.extend(
                    more.into_iter().filter(|g| (prefs.adult || !g.adult) && seen.insert(g.url.trim_end_matches('/').to_lowercase())),
                ),
                Err(e) => {
                    warning = Some(e);
                    break;
                }
            }
        }
        (games, warning)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_results_are_filtered_and_deduplicated() {
        let mut catalog = Catalog::default();
        let mut fixtures = parse(include_bytes!("web_games/featured.json"), false).unwrap();
        let mut extra = fixtures[0].clone();
        extra.url = "https://html5.gamemonetize.co/12345678/".into();
        extra.adult = true;
        fixtures.push(extra.clone());
        catalog.cache.insert(("All".into(), false), (Instant::now(), fixtures));
        catalog.cache.insert(("All".into(), true), (Instant::now(), vec![extra]));
        let mut prefs = Preferences::default();
        let (rows, warning) = catalog.list(&prefs, false);
        assert_eq!(rows.len(), 2);
        assert!(warning.is_none());
        prefs.adult = true;
        let (rows, warning) = catalog.list(&prefs, false);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].adult);
        assert!(warning.is_none());
    }
}
