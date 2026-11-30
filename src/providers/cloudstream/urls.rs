use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const URLS_JSON_ENDPOINT: &str =
    "https://raw.githubusercontent.com/SaurabhKaperwan/Utils/refs/heads/main/urls.json";

static URL_CACHE: LazyLock<Mutex<Option<(Instant, HashMap<String, String>)>>> =
    LazyLock::new(|| Mutex::new(None));

pub fn default_base_url(key: &str) -> &'static str {
    match key {
        "bollyflix" => "https://new1.bollyflix.tours",
        "moviesdrive" => "https://new5.moviesdrive.cyou",
        "moviesmod" => "https://moviesmod.free",
        "vegamovies" => "https://1vegamovies.shop",
        "multimovies" => "https://m1.multimovies.courses",
        "gdflix" => "https://new10.gdflix.io",
        "hubcloud" => "https://hubcloud.mov",
        "vcloud" => "https://vcloud.fit",
        _ => "",
    }
}

pub async fn resolve_base_url(client: &reqwest::Client, key: &str) -> String {
    if let Ok(lock) = URL_CACHE.lock()
        && let Some((ts, map)) = lock.as_ref()
        && ts.elapsed() < Duration::from_secs(900)
        && let Some(url) = map.get(key)
        && !url.trim().is_empty()
    {
        return url.trim_end_matches('/').to_string();
    }

    if let Ok(resp) = client
        .get(URLS_JSON_ENDPOINT)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        && let Ok(map) = resp.json::<HashMap<String, String>>().await
    {
        let resolved = map
            .get(key)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());
        if let Ok(mut lock) = URL_CACHE.lock() {
            *lock = Some((Instant::now(), map));
        }
        if let Some(url) = resolved {
            return url;
        }
    }

    default_base_url(key).to_string()
}

