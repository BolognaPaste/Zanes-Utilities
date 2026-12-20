//! FMHY shortcuts, navigation policy and the shared filter cache.
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, time::Duration};
use url::Url;
pub const HOME: &str = "https://fmhy.net/";
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub name: String,
    pub url: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub links: [Link; 4],
    pub block: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self { links: Default::default(), block: true }
    }
}
impl Preferences {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn normalized(&self) -> Result<Self, String> {
        let mut cfg = self.clone();
        for (i, l) in cfg.links.iter_mut().enumerate() {
            l.name = l.name.trim().chars().take(24).collect();
            let raw = l.url.trim();
            if raw.is_empty() {
                if !l.name.is_empty() {
                    return Err(format!("Button {} needs a link.", i + 1));
                }
                *l = Link::default();
                continue;
            }
            let addr = if raw.contains("://") { raw.to_owned() } else { format!("https://{raw}") };
            let url = web(&addr).ok_or_else(|| format!("Enter a valid HTTP or HTTPS address for button {}.", i + 1))?;
            if l.name.is_empty() {
                l.name = url.host_str().unwrap().trim_start_matches("www.").chars().take(24).collect()
            }
            l.url = url.into();
        }
        Ok(cfg)
    }
}
pub fn web(raw: &str) -> Option<Url> {
    if raw.len() > 8192 || raw.contains('\\') || raw.chars().any(char::is_control) {
        return None;
    }
    let u = Url::parse(raw).ok()?;
    (matches!(u.scheme(), "http" | "https") && u.host().is_some() && u.username().is_empty() && u.password().is_none()).then_some(u)
}
pub fn inside(raw: &str) -> bool {
    web(raw).is_some_and(|u| u.scheme() == "https" && u.host_str().is_some_and(|h| h == "fmhy.net" || h.ends_with(".fmhy.net")))
}
pub const LISTS: [(&str, &str); 9] = [
    ("uBlock filters", "https://ublockorigin.github.io/uAssets/filters/filters.min.txt"),
    ("Badware risks", "https://ublockorigin.github.io/uAssets/filters/badware.min.txt"),
    ("Privacy", "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt"),
    ("Quick fixes", "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt"),
    ("Unbreak", "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt"),
    ("Resource abuse", "https://ublockorigin.github.io/uAssets/filters/resource-abuse.txt"),
    ("EasyList", "https://easylist.to/easylist/easylist.txt"),
    ("EasyPrivacy", "https://easylist.to/easylist/easyprivacy.txt"),
    ("Peter Lowe", "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=1&mimetype=plaintext"),
];
const WEEK: Duration = Duration::from_secs(7 * 86400);
pub const CACHE: &str = "filters-v1.dat";
#[derive(Default, Debug)]
pub struct Report {
    pub available: Vec<&'static str>,
    pub stale: Vec<&'static str>,
    pub bytes: u64,
    pub lines: usize,
    pub saved: bool,
}
fn valid(text: &str) -> bool {
    let s = text.trim_start_matches('\u{feff}').trim_start();
    !s.starts_with('<') && s.lines().take(200).any(|line| line.starts_with('!') || line.starts_with("||") || line.starts_with("[Adblock"))
}
fn fetch(agent: &ureq::Agent, url: &str) -> Option<String> {
    let mut r = agent.get(url).call().ok()?;
    let data = r.body_mut().with_config().limit(12 * 1024 * 1024).read_to_string().ok()?;
    valid(&data).then_some(data)
}
/// Keep the last working copy of each list through individual download failures.
pub fn update(dir: &Path, force: bool) -> Report {
    let mut report = Report::default();
    let agent = ureq::Agent::new_with_config(ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).build());
    let mut set = adblock::FilterSet::new(false);
    let mut changed = false;
    let mut saved = true;
    std::thread::scope(|scope| {
        let jobs: Vec<_> = LISTS
            .iter()
            .enumerate()
            .map(|(i, &(name, url))| {
                let path = dir.join(format!("list-{i}.txt"));
                let agent = agent.clone();
                scope.spawn(move || {
                    let local = fs::read_to_string(&path).ok().filter(|s| valid(s));
                    let old =
                        fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_none_or(|age| age > WEEK);
                    if force || old || local.is_none() {
                        if let Some(new) = fetch(&agent, url) {
                            let ok = crate::store::write_whole(&path, new.as_bytes()).is_ok();
                            return (name, Some(new), true, false, ok);
                        }
                        return (name, local, false, true, true);
                    }
                    (name, local, false, false, true)
                })
            })
            .collect();
        for job in jobs {
            let (name, text, new, failed, ok) = job.join().unwrap();
            if failed {
                report.stale.push(name)
            }
            saved &= ok;
            changed |= new;
            if let Some(text) = text {
                report.available.push(name);
                report.bytes += text.len() as u64;
                report.lines += text.lines().filter(|s| !s.is_empty() && !s.starts_with(['!', '['])).count();
                set.add_filter_list(text, Default::default());
            }
        }
    });
    let path = dir.join(CACHE);
    if !report.available.is_empty() {
        if changed || read_engine(dir).is_none() {
            let engine = adblock::Engine::new_with_filter_set(set);
            saved &= crate::store::write_whole(&path, &engine.serialize()).is_ok();
        }
        report.saved = saved;
    }
    report
}
pub fn read_engine(dir: &Path) -> Option<adblock::Engine> {
    let data = fs::read(dir.join(CACHE)).ok()?;
    let mut engine = adblock::Engine::default();
    engine.deserialize(&data).ok()?;
    Some(engine)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routing() {
        for u in [HOME, "https://wiki.fmhy.net/path"] {
            assert!(inside(u))
        }
        for u in ["http://fmhy.net", "https://notfmhy.net", "https://fmhy.net.example.org"] {
            assert!(!inside(u));
            assert!(web(u).is_some())
        }
        for u in ["javascript:alert(1)", "file:///a", "data:text/plain,hi", "https://name:pw@fmhy.net", "mailto:user@example.org"] {
            assert!(web(u).is_none())
        }
    }
    #[test]
    fn shortcuts() {
        let mut p = Preferences::default();
        assert!(p.block);
        p.links[1].url = " www.example.org/page ".into();
        let clean = p.normalized().unwrap();
        assert_eq!(clean.links[1].name, "example.org");
        assert_eq!(clean.links[1].url, "https://www.example.org/page");
        p.links[2].name = "Somewhere".into();
        assert!(p.normalized().is_err());
        p.links[2].url = "ftp://example.org".into();
        assert!(p.normalized().is_err());
    }
    #[test]
    fn offline_cache() {
        let dir = std::env::temp_dir().join(format!("zu-fmhy-{}", crate::store::random_hex(8).unwrap()));
        fs::create_dir_all(&dir).unwrap();
        for i in 0..LISTS.len() {
            fs::write(dir.join(format!("list-{i}.txt")), "! Test\n||ads.example.org^\n@@||ads.example.org/ok^\nexample.org##.sponsor")
                .unwrap()
        }
        assert!(!valid("<html>error</html>"));
        let report = update(&dir, false);
        assert!(report.saved && report.stale.is_empty());
        let engine = read_engine(&dir).unwrap();
        let blocked = |url| {
            engine
                .check_network_request(&adblock::request::Request::new(url, "https://example.org", "script", "GET").unwrap())
                .should_block()
        };
        assert!(blocked("https://ads.example.org/foo"));
        assert!(!blocked("https://ads.example.org/ok/file"));
        assert!(engine.url_cosmetic_resources("https://example.org").hide_selectors.contains(".sponsor"));
        fs::remove_dir_all(dir).unwrap();
    }
}
