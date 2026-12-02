use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Deserialize)]
struct ItunesResponse {
    results: Vec<ItunesResult>,
}

#[derive(Deserialize)]
struct ItunesResult {
    #[serde(rename = "artworkUrl100")]
    artwork_url_100: Option<String>,
}

pub struct CoverResolver {
    agent: ureq::Agent,
    cache: HashMap<(String, String), Option<String>>,
}

impl CoverResolver {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(3)))
            .build();
        Self {
            agent: config.into(),
            cache: HashMap::new(),
        }
    }

    pub fn lookup(&mut self, title: &str, artist: &str) -> Option<String> {
        let t = title.trim();
        let a = artist.trim();
        if t.is_empty() {
            return None;
        }

        let key = (t.to_lowercase(), a.to_lowercase());
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }

        let found = self.fetch_itunes_artwork(t, a);
        if self.cache.len() > 512 {
            self.cache.clear();
        }
        self.cache.insert(key, found.clone());
        found
    }

    fn fetch_itunes_artwork(&self, title: &str, artist: &str) -> Option<String> {
        let query = if artist.is_empty() {
            title.to_string()
        } else {
            format!("{artist} {title}")
        };

        let mut resp = self
            .agent
            .get("https://itunes.apple.com/search")
            .query("term", &query)
            .query("entity", "song")
            .query("limit", "1")
            .call()
            .ok()?;

        let text = resp.body_mut().read_to_string().ok()?;
        let body: ItunesResponse = serde_json::from_str(&text).ok()?;
        let url = body.results.into_iter().next()?.artwork_url_100?;
        Some(url.replace("100x100bb", "512x512bb"))
    }
}
