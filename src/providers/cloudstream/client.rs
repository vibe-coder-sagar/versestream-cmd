use super::extractors::{decode_base64_str, fix_url, resolve_mirror_url};
use super::urls::{default_base_url, resolve_base_url};
use crate::providers::models::{
    CatalogItem, Episode, MediaDetails, MediaType, PlaybackSource, ProviderError, ProviderKind,
    ProviderMediaId, Release, ResolutionIntent, Season, SourceMirror, extract_4digit_year,
};
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const BROWSER_UA: &str = crate::net::DEFAULT_BROWSER_USER_AGENT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudStreamKind {
    Bollyflix,
    MoviesDrive,
    Moviesmod,
    VegaMovies,
    Multimovies,
}

impl CloudStreamKind {
    pub fn provider_kind(self) -> ProviderKind {
        match self {
            Self::Bollyflix => ProviderKind::Bollyflix,
            Self::MoviesDrive => ProviderKind::MoviesDrive,
            Self::Moviesmod => ProviderKind::Moviesmod,
            Self::VegaMovies => ProviderKind::VegaMovies,
            Self::Multimovies => ProviderKind::Multimovies,
        }
    }

    pub fn url_key(self) -> &'static str {
        match self {
            Self::Bollyflix => "bollyflix",
            Self::MoviesDrive => "moviesdrive",
            Self::Moviesmod => "moviesmod",
            Self::VegaMovies => "vegamovies",
            Self::Multimovies => "multimovies",
        }
    }

    pub fn display_name(self) -> &'static str {
        self.provider_kind().label()
    }
}

type PageCache = Arc<Mutex<Option<(String, Instant, String)>>>;

#[derive(Clone)]
pub struct CloudStreamClient {
    kind: CloudStreamKind,
    client: reqwest::Client,
    page_cache: PageCache,
}

#[derive(Debug, Deserialize)]
struct MeiliSearchResponse {
    #[serde(default)]
    hits: Vec<MeiliHit>,
}

#[derive(Debug, Deserialize)]
struct MeiliHit {
    document: MeiliDocument,
}

#[derive(Debug, Deserialize)]
struct MeiliDocument {
    #[serde(default, alias = "postTitle")]
    post_title: String,
    #[serde(default)]
    permalink: String,
    #[serde(default, alias = "postThumbnail")]
    post_thumbnail: String,
}

#[derive(Debug, Deserialize)]
struct MultiV2Response {
    #[serde(default)]
    results: Vec<MultiV2Item>,
    #[serde(default)]
    movies: Vec<MultiV2Item>,
    #[serde(default, alias = "tv")]
    tv_shows: Vec<MultiV2Item>,
}

#[derive(Debug, Deserialize)]
struct MultiV2Item {
    #[serde(default)]
    title: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    poster: String,
    #[serde(default)]
    poster_path: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    year: Option<serde_json::Value>,
}

static SEL_POST_CARDS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.post-cards > article").unwrap());
static SEL_MDRIVE_GRID: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("#moviesGridMain > a").unwrap());
static SEL_VEGA_GRID: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.movies-grid > a").unwrap());
static SEL_MULTI_CARDS: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("article.poster-card, div#archive-content div.item, div.search-page div.result-item, article.item").unwrap()
});
static SEL_A: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
static SEL_IMG: LazyLock<Selector> = LazyLock::new(|| Selector::parse("img").unwrap());
static SEL_P: LazyLock<Selector> = LazyLock::new(|| Selector::parse("p").unwrap());
static SEL_TITLE: LazyLock<Selector> = LazyLock::new(|| Selector::parse("title").unwrap());
static SEL_OG_TITLE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[property='og:title']").unwrap());
static SEL_OG_IMAGE: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[property='og:image']").unwrap());
static SEL_H1: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("h1.cinejoy-detail-title, div.sheader h1, h1").unwrap());
static SEL_BOLLY_SUMMARY: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("span#summary").unwrap());
static SEL_MOD_TEASER: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.imdbwp__teaser").unwrap());
static SEL_BOLLY_DL: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a.dl[href]").unwrap());
static SEL_BOLLY_SERIES_BTN: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("a.maxbutton-download-links[href], a.dl[href], a.btnn[href]").unwrap()
});
static SEL_H3_A: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h3 > a[href]").unwrap());
static SEL_H3_H4: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h3, h4").unwrap());
static SEL_H5_A: LazyLock<Selector> = LazyLock::new(|| Selector::parse("h5 > a[href]").unwrap());
static SEL_MOD_MOVIE_BTN: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a.maxbutton-download-links[href]").unwrap());
static SEL_MULTI_SEASON_OPT: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("select.cinejoy-season-select option").unwrap());
static SEL_MULTI_EP_DATA: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("[data-season][data-episode]").unwrap());
static SEL_MOD_SERIES_BTN: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(
        "a.maxbutton-episode-links[href], a.maxbutton-g-drive[href], a.maxbutton-af-download[href]",
    )
    .unwrap()
});
static SEL_MOD_DL_BTN: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a.maxbutton-1[href], a.maxbutton-5[href]").unwrap());
static SEL_VEGA_DWD_BTN: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a:has(button.dwd-button)[href]").unwrap());
static SEL_VEGA_HTAGS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("main > h3, main > h5").unwrap());
static SEL_DOOPLAY_OPT: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("li.dooplay_player_option").unwrap());

impl CloudStreamClient {
    pub fn new(kind: CloudStreamKind) -> Self {
        let client = crate::net::http_client_builder()
            .user_agent(BROWSER_UA)
            .timeout(Duration::from_secs(18))
            .build()
            .unwrap_or_default();
        Self {
            kind,
            client,
            page_cache: Arc::new(Mutex::new(None)),
        }
    }

    pub fn kind(&self) -> CloudStreamKind {
        self.kind
    }

    async fn base_url(&self) -> String {
        let env_key = match self.kind {
            CloudStreamKind::Bollyflix => "VERSESTREAM_BOLLYFLIX_URL",
            CloudStreamKind::MoviesDrive => "VERSESTREAM_MOVIESDRIVE_URL",
            CloudStreamKind::Moviesmod => "VERSESTREAM_MOVIESMOD_URL",
            CloudStreamKind::VegaMovies => "VERSESTREAM_VEGAMOVIES_URL",
            CloudStreamKind::Multimovies => "VERSESTREAM_MULTIMOVIES_URL",
        };
        if let Ok(val) = std::env::var(env_key)
            && !val.trim().is_empty()
        {
            return val.trim().trim_end_matches('/').to_string();
        }
        let resolved = resolve_base_url(&self.client, self.kind.url_key()).await;
        let base = if resolved.is_empty() {
            default_base_url(self.kind.url_key()).to_string()
        } else {
            resolved
        };
        if self.kind == CloudStreamKind::VegaMovies {
            return resolve_vegamovies_live_base(&self.client, &base).await;
        }
        base
    }

    async fn fetch_text(&self, url: &str) -> Result<String, ProviderError> {
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(ProviderError::Network(format!(
                "{} returned HTTP {}",
                self.kind.display_name(),
                status.as_u16()
            )));
        }
        resp.text()
            .await
            .map_err(|e| ProviderError::Network(e.to_string()))
    }

    async fn fetch_cached_page(&self, id: &str) -> Result<(String, String), ProviderError> {
        let base = self.base_url().await;
        let full_url = if id.starts_with("http://") || id.starts_with("https://") {
            id.to_string()
        } else {
            fix_url(id, &base)
        };
        if let Ok(lock) = self.page_cache.lock()
            && let Some((cached_url, ts, html)) = lock.as_ref()
            && cached_url == &full_url
            && ts.elapsed() < Duration::from_secs(60)
        {
            return Ok((full_url, html.clone()));
        }
        let html = self.fetch_text(&full_url).await?;
        if let Ok(mut lock) = self.page_cache.lock() {
            *lock = Some((full_url.clone(), Instant::now(), html.clone()));
        }
        Ok((full_url, html))
    }

    pub async fn search(&self, query: &str) -> Result<Vec<CatalogItem>, ProviderError> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let base = self.base_url().await;
        let encoded = urlencoding_simple(q);

        match self.kind {
            CloudStreamKind::Bollyflix => {
                let url = format!("{base}/search/{encoded}/page/1/");
                let html = self.fetch_text(&url).await?;
                Ok(parse_post_cards(&base, &html, self.kind.provider_kind()))
            }
            CloudStreamKind::Moviesmod => {
                let url = format!("{base}/search/{encoded}/page/1");
                let html = self.fetch_text(&url).await?;
                Ok(parse_post_cards(&base, &html, self.kind.provider_kind()))
            }
            CloudStreamKind::MoviesDrive => {
                let api_url = format!("{base}/search.php?q={encoded}&page=1");
                if let Ok(text) = self.fetch_text(&api_url).await
                    && let Ok(parsed) = serde_json::from_str::<MeiliSearchResponse>(&text)
                    && !parsed.hits.is_empty()
                {
                    return Ok(meili_to_catalog(
                        &base,
                        parsed,
                        ProviderKind::MoviesDrive,
                    ));
                }
                let html_url = format!("{base}/?s={encoded}");
                let html = self.fetch_text(&html_url).await?;
                Ok(parse_anchor_cards(
                    &base,
                    &html,
                    &SEL_MDRIVE_GRID,
                    ProviderKind::MoviesDrive,
                ))
            }
            CloudStreamKind::VegaMovies => {
                let api_url = format!("{base}/search.php?q={encoded}&page=1");
                if let Ok(text) = self.fetch_text(&api_url).await
                    && let Ok(parsed) = serde_json::from_str::<MeiliSearchResponse>(&text)
                    && !parsed.hits.is_empty()
                {
                    return Ok(meili_to_catalog(
                        &base,
                        parsed,
                        ProviderKind::VegaMovies,
                    ));
                }
                let html_url = format!("{base}/?s={encoded}");
                let html = self.fetch_text(&html_url).await?;
                Ok(parse_anchor_cards(
                    &base,
                    &html,
                    &SEL_VEGA_GRID,
                    ProviderKind::VegaMovies,
                ))
            }
            CloudStreamKind::Multimovies => {
                let mut items = Vec::new();
                let mut seen = HashSet::new();

                let api_url = format!("{base}/api/search?q={encoded}&limit=12");
                if let Ok(text) = self.fetch_text(&api_url).await
                    && let Ok(v2) = serde_json::from_str::<MultiV2Response>(&text)
                {
                    for entry in v2
                        .results
                        .into_iter()
                        .chain(v2.movies.into_iter())
                        .chain(v2.tv_shows.into_iter())
                    {
                        let title = if !entry.title.trim().is_empty() {
                            entry.title.trim().to_string()
                        } else {
                            entry.name.trim().to_string()
                        };
                        if title.is_empty() || entry.url.trim().is_empty() {
                            continue;
                        }
                        let full = fix_url(&entry.url, &base);
                        if !seen.insert(full.clone()) {
                            continue;
                        }
                        let poster = if !entry.poster.is_empty() {
                            fix_url(&entry.poster, &base)
                        } else if !entry.poster_path.is_empty() {
                            fix_url(&entry.poster_path, &base)
                        } else {
                            String::new()
                        };
                        let year = entry
                            .year
                            .as_ref()
                            .and_then(|v| v.as_i64().map(|n| n.to_string()))
                            .unwrap_or_else(|| extract_4digit_year(&title));
                        let media_type =
                            if entry.kind == "tv" || full.contains("/series/") || full.contains("/tvshows/") {
                                MediaType::Series
                            } else {
                                MediaType::Movie
                            };
                        items.push(make_catalog_item(
                            ProviderKind::Multimovies,
                            full,
                            clean_title(&title),
                            media_type,
                            year,
                            poster,
                        ));
                    }
                }

                let html_url = format!("{base}/?s={encoded}");
                if let Ok(html) = self.fetch_text(&html_url).await {
                    let doc = Html::parse_document(&html);
                    for card in doc.select(&SEL_MULTI_CARDS) {
                        if let Some(a) = card.select(&SEL_A).next()
                            && let Some(href) = a.value().attr("href")
                        {
                            let full = fix_url(href, &base);
                            if !seen.insert(full.clone()) {
                                continue;
                            }
                            let title = a
                                .value()
                                .attr("title")
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| card.text().collect::<String>().trim().to_string());
                            if title.is_empty() {
                                continue;
                            }
                            let poster = card
                                .select(&SEL_IMG)
                                .next()
                                .and_then(|img| {
                                    img.value()
                                        .attr("data-src")
                                        .or_else(|| img.value().attr("src"))
                                })
                                .map(|s| fix_url(s, &base))
                                .unwrap_or_default();
                            let media_type =
                                if full.contains("/series/") || full.contains("/tvshows/") {
                                    MediaType::Series
                                } else {
                                    MediaType::Movie
                                };
                            items.push(make_catalog_item(
                                ProviderKind::Multimovies,
                                full,
                                clean_title(&title),
                                media_type,
                                extract_4digit_year(&title),
                                poster,
                            ));
                        }
                    }
                }

                Ok(items)
            }
        }
    }

    pub async fn details(&self, id: &str) -> Result<MediaDetails, ProviderError> {
        let (page_url, html) = self.fetch_cached_page(id).await?;
        let (title, poster_url, description, is_series) = {
            let doc = Html::parse_document(&html);
            let title = extract_page_title(&doc, self.kind);
            let poster = doc
                .select(&SEL_OG_IMAGE)
                .next()
                .and_then(|e| e.value().attr("content"))
                .map(str::to_string)
                .unwrap_or_default();
            let desc = match self.kind {
                CloudStreamKind::Bollyflix => doc
                    .select(&SEL_BOLLY_SUMMARY)
                    .next()
                    .map(|e| e.text().collect::<String>().trim().to_string())
                    .unwrap_or_default(),
                CloudStreamKind::Moviesmod => doc
                    .select(&SEL_MOD_TEASER)
                    .next()
                    .map(|e| e.text().collect::<String>().trim().to_string())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            let is_series = detect_is_series(&doc, &title, &page_url, self.kind);
            (title, poster, desc, is_series)
        };

        let year = extract_4digit_year(&title);
        let seasons = if is_series {
            self.extract_series_seasons(&page_url, &html).await
        } else {
            Vec::new()
        };

        let media_type = if !seasons.is_empty() || is_series {
            MediaType::Series
        } else {
            MediaType::Movie
        };

        Ok(MediaDetails {
            id: ProviderMediaId {
                provider: self.kind.provider_kind(),
                value: page_url,
            },
            title,
            media_type,
            year: if year.is_empty() { None } else { Some(year) },
            description: if description.is_empty() {
                None
            } else {
                Some(description)
            },
            tagline: None,
            imdb_rating: None,
            director: None,
            stars: None,
            prints: None,
            audios: None,
            poster_url: if poster_url.is_empty() {
                None
            } else {
                Some(poster_url)
            },
            duration: None,
            genres: Vec::new(),
            seasons,
            dubs: Vec::new(),
        })
    }

    async fn extract_series_seasons(&self, _page_url: &str, html: &str) -> Vec<Season> {
        let mut season_eps: BTreeMap<usize, BTreeMap<usize, ()>> = BTreeMap::new();

        match self.kind {
            CloudStreamKind::Bollyflix => {
                let btns = {
                    let doc = Html::parse_document(html);
                    doc.select(&SEL_BOLLY_SERIES_BTN)
                        .filter_map(|el| {
                            let href = el.value().attr("href")?.to_string();
                            let ctx = previous_sibling_text(el);
                            let s = extract_season_num(&ctx).max(1);
                            Some((s, href))
                        })
                        .collect::<Vec<_>>()
                };
                for (s, raw_link) in dedup_season_links(btns).into_iter().take(15) {
                    let mut link = raw_link;
                    if !link.contains("fastdlserver") && link.contains("?id=") {
                        if let Some(decoded) =
                            super::extractors::bypass_sidexfee(&self.client, &link).await
                        {
                            link = decoded;
                        }
                    }
                    if let Ok(sub_html) = self.fetch_text(&link).await {
                        let sub_doc = Html::parse_document(&sub_html);
                        let mut ep = 1usize;
                        for a in sub_doc.select(&SEL_H3_A) {
                            let text = a.text().collect::<String>();
                            if text.to_ascii_lowercase().contains("zip") {
                                continue;
                            }
                            season_eps.entry(s).or_default().insert(ep, ());
                            ep += 1;
                        }
                    }
                }
            }
            CloudStreamKind::MoviesDrive => {
                let btns = {
                    let doc = Html::parse_document(html);
                    doc.select(&SEL_H5_A)
                        .filter_map(|el| {
                            let text = el.text().collect::<String>();
                            if text.to_ascii_lowercase().contains("zip") {
                                return None;
                            }
                            let href = el.value().attr("href")?.to_string();
                            let ctx = previous_sibling_text(el);
                            let s = extract_season_num(&ctx).max(1);
                            Some((s, href))
                        })
                        .collect::<Vec<_>>()
                };
                for (s, link) in dedup_season_links(btns).into_iter().take(15) {
                    if let Ok(sub_html) = self.fetch_text(&link).await {
                        let sub_doc = Html::parse_document(&sub_html);
                        let mut ep = 1usize;
                        for a in sub_doc.select(&SEL_A) {
                            let href = a.value().attr("href").unwrap_or("").to_ascii_lowercase();
                            if href.contains("hubcloud") || href.contains("gdflix") {
                                season_eps.entry(s).or_default().insert(ep, ());
                                ep += 1;
                            }
                        }
                    }
                }
            }
            CloudStreamKind::Moviesmod => {
                let btns = {
                    let doc = Html::parse_document(html);
                    doc.select(&SEL_MOD_SERIES_BTN)
                        .filter_map(|el| {
                            let href = el.value().attr("href")?.to_string();
                            let ctx = previous_sibling_text(el);
                            let s = extract_season_num(&ctx).max(1);
                            Some((s, href))
                        })
                        .collect::<Vec<_>>()
                };
                for (s, raw_link) in dedup_season_links(btns).into_iter().take(15) {
                    let link = if let Some(b64) = raw_link.split("url=").nth(1) {
                        decode_base64_str(b64).unwrap_or(raw_link)
                    } else {
                        raw_link
                    };
                    if let Ok(sub_html) = self.fetch_text(&link).await {
                        let sub_doc = Html::parse_document(&sub_html);
                        let mut ep = 1usize;
                        for h in sub_doc.select(&SEL_H3_H4) {
                            if h.select(&SEL_A).next().is_some() {
                                season_eps.entry(s).or_default().insert(ep, ());
                                ep += 1;
                            }
                        }
                    }
                }
            }
            CloudStreamKind::VegaMovies => {
                let btns = {
                    let doc = Html::parse_document(html);
                    let mut out = Vec::new();
                    for tag in doc.select(&SEL_VEGA_HTAGS) {
                        let t = tag.text().collect::<String>();
                        let lower = t.to_ascii_lowercase();
                        if lower.contains("zip") || (!lower.contains("4k") && !lower.contains("0p")) {
                            continue;
                        }
                        let s = extract_season_num(&t).max(1);
                        if let Some(next_el) = tag.next_sibling().and_then(ElementRef::wrap) {
                            for a in next_el.select(&SEL_A) {
                                let at = a.text().collect::<String>().to_ascii_lowercase();
                                if at.contains("v-cloud")
                                    || at.contains("episode")
                                    || at.contains("download")
                                    || at.contains("g-direct")
                                {
                                    if let Some(href) = a.value().attr("href") {
                                        out.push((s, href.to_string()));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    out
                };
                for (s, link) in dedup_season_links(btns).into_iter().take(15) {
                    if let Ok(sub_html) = self.fetch_text(&link).await {
                        let sub_doc = Html::parse_document(&sub_html);
                        let mut ep = 1usize;
                        for a in sub_doc.select(&SEL_A) {
                            if let Some(href) = a.value().attr("href")
                                && href.to_ascii_lowercase().contains("vcloud")
                            {
                                season_eps.entry(s).or_default().insert(ep, ());
                                ep += 1;
                            }
                        }
                    }
                }
            }
            CloudStreamKind::Multimovies => {
                let doc = Html::parse_document(html);
                for opt in doc.select(&SEL_MULTI_SEASON_OPT) {
                    let val = opt.value().attr("value").unwrap_or("").trim();
                    let text = opt.text().collect::<String>();
                    if let Ok(s) = val.parse::<usize>()
                        && s > 0
                    {
                        let ep_count = text
                            .split('·')
                            .nth(1)
                            .and_then(|part| {
                                part.split_whitespace()
                                    .find_map(|w| w.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if ep_count > 0 {
                            let entry = season_eps.entry(s).or_default();
                            for ep in 1..=ep_count {
                                entry.insert(ep, ());
                            }
                        } else {
                            season_eps.entry(s).or_default().insert(1, ());
                        }
                    }
                }
                for el in doc.select(&SEL_MULTI_EP_DATA) {
                    if let (Some(s_str), Some(e_str)) =
                        (el.value().attr("data-season"), el.value().attr("data-episode"))
                        && let (Ok(s), Ok(e)) = (
                            s_str.trim().parse::<usize>(),
                            e_str.trim().parse::<usize>(),
                        )
                        && s > 0
                        && e > 0
                    {
                        season_eps.entry(s).or_default().insert(e, ());
                    }
                }
                if season_eps.is_empty() {
                    season_eps.entry(1).or_default().insert(1, ());
                }
            }
        }

        season_eps
            .into_iter()
            .map(|(s, eps)| Season {
                number: s,
                episodes: eps
                    .into_keys()
                    .map(|e| Episode {
                        season: s,
                        number: e,
                        title: Some(format!("Episode {e}")),
                        overview: None,
                    })
                    .collect(),
            })
            .collect()
    }

    pub async fn releases(
        &self,
        id: &str,
        season: usize,
        episode: usize,
    ) -> Result<Vec<Release>, ProviderError> {
        let (page_url, html) = self.fetch_cached_page(id).await?;
        let mut links: Vec<(String, String)> = Vec::new(); // (label, url)

        match self.kind {
            CloudStreamKind::Bollyflix => {
                if season > 0 && episode > 0 {
                    let btns = {
                        let doc = Html::parse_document(&html);
                        doc.select(&SEL_BOLLY_SERIES_BTN)
                            .filter_map(|el| {
                                let href = el.value().attr("href")?.to_string();
                                let ctx = previous_sibling_text(el);
                                let s = extract_season_num(&ctx).max(1);
                                Some((s, ctx, href))
                            })
                            .collect::<Vec<_>>()
                    };
                    for (s, ctx, raw_link) in btns {
                        if s != season {
                            continue;
                        }
                        let mut link = raw_link;
                        if !link.contains("fastdlserver") && link.contains("?id=") {
                            if let Some(decoded) =
                                super::extractors::bypass_sidexfee(&self.client, &link).await
                            {
                                link = decoded;
                            }
                        }
                        if let Ok(sub_html) = self.fetch_text(&link).await {
                            let sub_doc = Html::parse_document(&sub_html);
                            let mut ep_idx = 1usize;
                            for a in sub_doc.select(&SEL_H3_A) {
                                let text = a.text().collect::<String>();
                                if text.to_ascii_lowercase().contains("zip") {
                                    continue;
                                }
                                if ep_idx == episode {
                                    if let Some(href) = a.value().attr("href") {
                                        let label = if ctx.is_empty() {
                                            text.trim().to_string()
                                        } else {
                                            ctx.clone()
                                        };
                                        links.push((label, href.to_string()));
                                    }
                                    break;
                                }
                                ep_idx += 1;
                            }
                        }
                    }
                } else {
                    let raw_links = {
                        let doc = Html::parse_document(&html);
                        doc.select(&SEL_BOLLY_DL)
                            .filter_map(|el| {
                                let href = el.value().attr("href")?.to_string();
                                let label = previous_sibling_text(el);
                                Some((label, href))
                            })
                            .collect::<Vec<_>>()
                    };
                    for (label, raw) in raw_links {
                        let mut link = raw;
                        if !link.contains("fastdlserver") && link.contains("?id=") {
                            if let Some(decoded) =
                                super::extractors::bypass_sidexfee(&self.client, &link).await
                            {
                                link = decoded;
                            }
                        }
                        links.push((label, link));
                    }
                }
            }
            CloudStreamKind::MoviesDrive => {
                let btns = {
                    let doc = Html::parse_document(&html);
                    doc.select(&SEL_H5_A)
                        .filter_map(|el| {
                            let text = el.text().collect::<String>();
                            if season > 0 && text.to_ascii_lowercase().contains("zip") {
                                return None;
                            }
                            let href = el.value().attr("href")?.to_string();
                            let ctx = previous_sibling_text(el);
                            let s = extract_season_num(&ctx).max(1);
                            Some((s, text, href))
                        })
                        .collect::<Vec<_>>()
                };
                for (s, label, link) in btns {
                    if season > 0 && s != season {
                        continue;
                    }
                    if let Ok(sub_html) = self.fetch_text(&link).await {
                        let sub_doc = Html::parse_document(&sub_html);
                        let mut ep_idx = 1usize;
                        for a in sub_doc.select(&SEL_A) {
                            let href = a.value().attr("href").unwrap_or("");
                            let lower = href.to_ascii_lowercase();
                            if lower.contains("hubcloud")
                                || lower.contains("gdflix")
                                || lower.contains("gdlink")
                            {
                                if season == 0 || episode == 0 || ep_idx == episode {
                                    let a_text = a.text().collect::<String>().trim().to_string();
                                    let full_label = format!("{label} {a_text}").trim().to_string();
                                    links.push((full_label, href.to_string()));
                                }
                                ep_idx += 1;
                            }
                        }
                    }
                }
            }
            CloudStreamKind::Moviesmod => {
                if season > 0 && episode > 0 {
                    let btns = {
                        let doc = Html::parse_document(&html);
                        doc.select(&SEL_MOD_SERIES_BTN)
                            .filter_map(|el| {
                                let href = el.value().attr("href")?.to_string();
                                let ctx = previous_sibling_text(el);
                                let s = extract_season_num(&ctx).max(1);
                                Some((s, ctx, href))
                            })
                            .collect::<Vec<_>>()
                    };
                    for (s, ctx, raw_link) in btns {
                        if s != season {
                            continue;
                        }
                        let link = if let Some(b64) = raw_link.split("url=").nth(1) {
                            decode_base64_str(b64).unwrap_or(raw_link)
                        } else {
                            raw_link
                        };
                        if let Ok(sub_html) = self.fetch_text(&link).await {
                            let sub_doc = Html::parse_document(&sub_html);
                            let mut ep_idx = 1usize;
                            for h in sub_doc.select(&SEL_H3_H4) {
                                if let Some(a) = h.select(&SEL_A).next()
                                    && let Some(href) = a.value().attr("href")
                                {
                                    if ep_idx == episode {
                                        links.push((ctx.clone(), href.to_string()));
                                        break;
                                    }
                                    ep_idx += 1;
                                }
                            }
                        }
                    }
                } else {
                    let btns = {
                        let doc = Html::parse_document(&html);
                        doc.select(&SEL_MOD_MOVIE_BTN)
                            .filter_map(|el| {
                                let href = el.value().attr("href")?.to_string();
                                let label = el.text().collect::<String>().trim().to_string();
                                Some((label, href))
                            })
                            .collect::<Vec<_>>()
                    };
                    for (label, raw_link) in btns {
                        let link = if let Some(b64) = raw_link.split("url=").nth(1) {
                            decode_base64_str(b64).unwrap_or(raw_link)
                        } else {
                            raw_link
                        };
                        if let Ok(sub_html) = self.fetch_text(&link).await {
                            let sub_doc = Html::parse_document(&sub_html);
                            if let Some(a) = sub_doc.select(&SEL_MOD_DL_BTN).next()
                                && let Some(href) = a.value().attr("href")
                            {
                                links.push((label, href.to_string()));
                            }
                        }
                    }
                }
            }
            CloudStreamKind::VegaMovies => {
                if season > 0 && episode > 0 {
                    let btns = {
                        let doc = Html::parse_document(&html);
                        let mut out = Vec::new();
                        for tag in doc.select(&SEL_VEGA_HTAGS) {
                            let t = tag.text().collect::<String>();
                            let lower = t.to_ascii_lowercase();
                            if lower.contains("zip")
                                || (!lower.contains("4k") && !lower.contains("0p"))
                            {
                                continue;
                            }
                            let s = extract_season_num(&t).max(1);
                            if s != season {
                                continue;
                            }
                            if let Some(next_el) = tag.next_sibling().and_then(ElementRef::wrap) {
                                for a in next_el.select(&SEL_A) {
                                    let at = a.text().collect::<String>().to_ascii_lowercase();
                                    if at.contains("v-cloud")
                                        || at.contains("episode")
                                        || at.contains("download")
                                        || at.contains("g-direct")
                                    {
                                        if let Some(href) = a.value().attr("href") {
                                            out.push((t.clone(), href.to_string()));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        out
                    };
                    for (label, link) in btns {
                        if let Ok(sub_html) = self.fetch_text(&link).await {
                            let sub_doc = Html::parse_document(&sub_html);
                            let mut ep_idx = 1usize;
                            for a in sub_doc.select(&SEL_A) {
                                if let Some(href) = a.value().attr("href")
                                    && href.to_ascii_lowercase().contains("vcloud")
                                {
                                    if ep_idx == episode {
                                        links.push((label.clone(), href.to_string()));
                                        break;
                                    }
                                    ep_idx += 1;
                                }
                            }
                        }
                    }
                } else {
                    let btns = {
                        let doc = Html::parse_document(&html);
                        doc.select(&SEL_VEGA_DWD_BTN)
                            .filter_map(|el| {
                                let href = el.value().attr("href")?.to_string();
                                let label = el.text().collect::<String>().trim().to_string();
                                Some((label, fix_url(&href, &page_url)))
                            })
                            .collect::<Vec<_>>()
                    };
                    for (label, link) in btns {
                        if let Ok(sub_html) = self.fetch_text(&link).await {
                            let sub_doc = Html::parse_document(&sub_html);
                            for a in sub_doc.select(&SEL_A) {
                                if let Some(href) = a.value().attr("href") {
                                    let lower = href.to_ascii_lowercase();
                                    if lower.contains("vcloud")
                                        || lower.contains("hubcloud")
                                        || lower.contains("gdflix")
                                    {
                                        links.push((label.clone(), href.to_string()));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            CloudStreamKind::Multimovies => {
                let target_html = if season > 0 && episode > 0 {
                    let base_page = page_url
                        .split("/season/")
                        .next()
                        .unwrap_or(&page_url)
                        .trim_end_matches('/');
                    let ep_url = format!("{base_page}/season/{season}/episode/{episode}");
                    self.fetch_text(&ep_url).await.unwrap_or_else(|_| html.clone())
                } else {
                    html.clone()
                };
                // 1) Try watchConfig.initialServers
                if let Some(pos) = target_html.find("watchConfig")
                    && let Some(arr_start) = target_html[pos..].find('[')
                    && let Some(arr_end) = target_html[pos + arr_start..].find(']')
                {
                    let slice = &target_html[pos + arr_start..=pos + arr_start + arr_end];
                    if let Ok(servers) = serde_json::from_str::<Vec<serde_json::Value>>(slice) {
                        for srv in servers {
                            if let Some(u) = srv.get("url").and_then(|v| v.as_str()) {
                                let name = srv
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Multimovies");
                                links.push((name.to_string(), u.replace("\\/", "/")));
                            }
                        }
                    }
                }
                // 2) Try DooPlay player options
                let opts = {
                    let doc = Html::parse_document(&target_html);
                    doc.select(&SEL_DOOPLAY_OPT)
                        .filter_map(|el| {
                            let post = el.value().attr("data-post")?.to_string();
                            let nume = el.value().attr("data-nume")?.to_string();
                            let ptype = el.value().attr("data-type")?.to_string();
                            let label = el.text().collect::<String>().trim().to_string();
                            Some((label, post, nume, ptype))
                        })
                        .collect::<Vec<_>>()
                };
                if !opts.is_empty() {
                    let base = super::extractors::base_origin(&page_url);
                    let ajax_url = format!("{base}/wp-admin/admin-ajax.php");
                    for (label, post, nume, ptype) in opts.into_iter().take(5) {
                        if let Ok(resp) = self
                            .client
                            .post(&ajax_url)
                            .form(&[
                                ("action", "doo_player_ajax"),
                                ("post", post.as_str()),
                                ("nume", nume.as_str()),
                                ("type", ptype.as_str()),
                            ])
                            .send()
                            .await
                            && let Ok(json) = resp.json::<serde_json::Value>().await
                            && let Some(embed) = json.get("embed_url").and_then(|v| v.as_str())
                            && embed.starts_with("http")
                        {
                            links.push((label, embed.to_string()));
                        }
                    }
                }
            }
        }

        let provider = self.kind.provider_kind();
        let mut releases = Vec::new();
        let mut seen_urls = HashSet::new();
        for (idx, (label, link)) in links.into_iter().enumerate() {
            if link.is_empty() || !seen_urls.insert(link.clone()) {
                continue;
            }
            let resolution = infer_resolution(&label, &link);
            let title = if label.is_empty() {
                format!("{} Stream {}", self.kind.display_name(), idx + 1)
            } else {
                label.clone()
            };
            let host_label = infer_host_label(&link);
            releases.push(Release {
                provider,
                filename: title,
                quality: Some(resolution),
                codec: None,
                language: None,
                size_bytes: None,
                season: (season > 0).then_some(season),
                episode: (episode > 0).then_some(episode),
                mirrors: vec![SourceMirror {
                    label: host_label,
                    resolver_url: link,
                    headers: Vec::new(),
                    direct_file: false,
                }],
                resource_id: None,
            });
        }

        if releases.is_empty() {
            return Err(ProviderError::Unavailable(format!(
                "No playable links found on {}",
                self.kind.display_name()
            )));
        }

        Ok(releases)
    }

    pub async fn resolve_release(
        &self,
        release: &Release,
        intent: ResolutionIntent,
    ) -> Result<PlaybackSource, String> {
        let max_height = Some(release.resolution_u64()).filter(|&h| h > 0);
        let mut last_err = "No working mirrors found".to_string();

        for mirror in &release.mirrors {
            match resolve_mirror_url(&self.client, &mirror.resolver_url, intent).await {
                Ok(candidates) => {
                    for (url, label, headers) in candidates {
                        if url.starts_with("http") {
                            return Ok(PlaybackSource {
                                provider: self.kind.provider_kind(),
                                url,
                                headers,
                                subtitle: None,
                                source_label: if label.is_empty() {
                                    mirror.label.clone()
                                } else {
                                    label
                                },
                                max_height,
                            });
                        }
                    }
                }
                Err(e) => last_err = e,
            }
        }

        Err(last_err)
    }
}

fn urlencoding_simple(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn clean_title(raw: &str) -> String {
    raw.trim()
        .strip_prefix("Download ")
        .unwrap_or(raw.trim())
        .trim()
        .to_string()
}

fn make_catalog_item(
    provider: ProviderKind,
    id: String,
    title: String,
    media_type: MediaType,
    year: String,
    poster_url: String,
) -> CatalogItem {
    CatalogItem {
        id: ProviderMediaId {
            provider,
            value: id,
        },
        title,
        media_type,
        year: if year.is_empty() { None } else { Some(year) },
        poster_url: if poster_url.is_empty() {
            None
        } else {
            Some(poster_url)
        },
        season_count: None,
    }
}

fn parse_post_cards(base: &str, html: &str, provider: ProviderKind) -> Vec<CatalogItem> {
    let doc = Html::parse_document(html);
    let mut items = Vec::new();
    for card in doc.select(&SEL_POST_CARDS) {
        let Some(a) = card.select(&SEL_A).next() else {
            continue;
        };
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let raw_title = a
            .value()
            .attr("title")
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| card.text().collect::<String>());
        let title = clean_title(&raw_title);
        if title.is_empty() {
            continue;
        }
        let poster = card
            .select(&SEL_IMG)
            .next()
            .and_then(|img| {
                img.value()
                    .attr("data-src")
                    .or_else(|| img.value().attr("src"))
            })
            .map(|s| fix_url(s, base))
            .unwrap_or_default();
        let full = fix_url(href, base);
        let media_type = if title.to_ascii_lowercase().contains("season")
            || title.to_ascii_lowercase().contains("series")
            || full.contains("web-series")
        {
            MediaType::Series
        } else {
            MediaType::Movie
        };
        items.push(make_catalog_item(
            provider,
            full,
            title.clone(),
            media_type,
            extract_4digit_year(&title),
            poster,
        ));
    }
    items
}

fn parse_anchor_cards(
    base: &str,
    html: &str,
    selector: &Selector,
    provider: ProviderKind,
) -> Vec<CatalogItem> {
    let doc = Html::parse_document(html);
    let mut items = Vec::new();
    for a in doc.select(selector) {
        let Some(href) = a.value().attr("href") else {
            continue;
        };
        let img = a.select(&SEL_IMG).next();
        let raw_title = a
            .select(&SEL_P)
            .next()
            .map(|p| p.text().collect::<String>())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| img.and_then(|i| i.value().attr("alt")).map(str::to_string))
            .or_else(|| a.value().attr("title").map(str::to_string))
            .unwrap_or_default();
        let title = clean_title(&raw_title);
        if title.is_empty() {
            continue;
        }
        let poster = img
            .and_then(|i| i.value().attr("data-src").or_else(|| i.value().attr("src")))
            .map(|s| fix_url(s, base))
            .unwrap_or_default();
        let full = fix_url(href, base);
        let media_type = if title.to_ascii_lowercase().contains("season")
            || title.to_ascii_lowercase().contains("series")
        {
            MediaType::Series
        } else {
            MediaType::Movie
        };
        items.push(make_catalog_item(
            provider,
            full,
            title.clone(),
            media_type,
            extract_4digit_year(&title),
            poster,
        ));
    }
    items
}

fn meili_to_catalog(
    base: &str,
    resp: MeiliSearchResponse,
    provider: ProviderKind,
) -> Vec<CatalogItem> {
    resp.hits
        .into_iter()
        .filter_map(|h| {
            let title = clean_title(&h.document.post_title);
            if title.is_empty() || h.document.permalink.trim().is_empty() {
                return None;
            }
            let full = fix_url(&h.document.permalink, base);
            let poster = fix_url(&h.document.post_thumbnail, base);
            let media_type = if title.to_ascii_lowercase().contains("season")
                || title.to_ascii_lowercase().contains("series")
            {
                MediaType::Series
            } else {
                MediaType::Movie
            };
            Some(make_catalog_item(
                provider,
                full,
                title.clone(),
                media_type,
                extract_4digit_year(&title),
                poster,
            ))
        })
        .collect()
}

fn extract_page_title(doc: &Html, kind: CloudStreamKind) -> String {
    let raw = match kind {
        CloudStreamKind::Moviesmod => doc
            .select(&SEL_OG_TITLE)
            .next()
            .and_then(|e| e.value().attr("content"))
            .map(str::to_string),
        CloudStreamKind::Multimovies => doc
            .select(&SEL_H1)
            .next()
            .map(|e| e.text().collect::<String>()),
        _ => doc
            .select(&SEL_TITLE)
            .next()
            .map(|e| e.text().collect::<String>()),
    }
    .or_else(|| {
        doc.select(&SEL_TITLE)
            .next()
            .map(|e| e.text().collect::<String>())
    })
    .unwrap_or_default();
    clean_title(&raw)
}

fn detect_is_series(doc: &Html, title: &str, url: &str, kind: CloudStreamKind) -> bool {
    let lower_title = title.to_ascii_lowercase();
    let lower_url = url.to_ascii_lowercase();
    if lower_title.contains("series")
        || lower_title.contains("season")
        || lower_title.contains("episode")
        || lower_url.contains("web-series")
        || lower_url.contains("/series/")
        || lower_url.contains("/tvshows/")
    {
        return true;
    }
    if kind == CloudStreamKind::VegaMovies {
        let text = doc.root_element().text().collect::<String>().to_ascii_lowercase();
        return text.contains("series-synopsis") || text.contains("series info");
    }
    false
}

fn previous_sibling_text(el: ElementRef<'_>) -> String {
    if let Some(parent) = el.parent().and_then(ElementRef::wrap) {
        let mut prev = parent.prev_sibling();
        while let Some(node) = prev {
            if let Some(p_el) = ElementRef::wrap(node) {
                let t = p_el.text().collect::<String>().trim().to_string();
                if !t.is_empty() {
                    return t;
                }
            }
            prev = node.prev_sibling();
        }
    }
    String::new()
}

fn extract_season_num(text: &str) -> usize {
    let lower = text.to_ascii_lowercase();
    for pat in ["season ", "season", "s"] {
        if let Some(idx) = lower.find(pat) {
            let after = &lower[idx + pat.len()..];
            let digits: String = after
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<usize>()
                && n > 0
                && n < 100
            {
                return n;
            }
        }
    }
    0
}

fn infer_resolution(label: &str, url: &str) -> String {
    let combined = format!("{label} {url}").to_ascii_lowercase();
    if combined.contains("2160p") || combined.contains("4k") {
        "2160p".to_string()
    } else if combined.contains("1080p") {
        "1080p".to_string()
    } else if combined.contains("720p") {
        "720p".to_string()
    } else if combined.contains("480p") {
        "480p".to_string()
    } else {
        "1080p".to_string()
    }
}

fn infer_host_label(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    if lower.contains("hubcloud") {
        "HubCloud".to_string()
    } else if lower.contains("vcloud") {
        "VCloud".to_string()
    } else if lower.contains("gdflix") || lower.contains("gdlink") {
        "GDFlix".to_string()
    } else if lower.contains("driveleech") || lower.contains("driveseed") {
        "Driveleech".to_string()
    } else if lower.contains("fastdlserver") {
        "FastDL".to_string()
    } else if lower.contains("pixeldra") {
        "PixelDrain".to_string()
    } else if let Ok(parsed) = Url::parse(url) {
        parsed.host_str().unwrap_or("Direct").to_string()
    } else {
        "Direct".to_string()
    }
}

fn dedup_season_links(btns: Vec<(usize, String)>) -> Vec<(usize, String)> {
    let mut seen_seasons = HashSet::new();
    btns.into_iter()
        .filter(|(s, _)| seen_seasons.insert(*s))
        .collect()
}

static VEGA_LIVE_CACHE: LazyLock<Mutex<Option<(String, std::time::Instant)>>> =
    LazyLock::new(|| Mutex::new(None));

async fn resolve_vegamovies_live_base(client: &reqwest::Client, seed_base: &str) -> String {
    if let Ok(guard) = VEGA_LIVE_CACHE.lock()
        && let Some((cached, at)) = guard.as_ref()
        && at.elapsed() < std::time::Duration::from_secs(900)
    {
        return cached.clone();
    }

    let mut candidate = seed_base.trim_end_matches('/').to_string();
    // 1) Check if seed_base is a landing page linking to another domain or /?re=vg&t=2
    if let Ok(resp) = client.get(&candidate).send().await {
        let final_origin = super::extractors::base_origin(resp.url().as_str());
        if let Ok(html) = resp.text().await {
            if !html.contains("movies-grid") {
                // Check for direct ?re=vg&t=2 redirect on final_origin or linked domain
                let mut hop_origin = final_origin.clone();
                if let Some(pos) = html.find("href=\"https://") {
                    let rest = &html[pos + 6..];
                    if let Some(end) = rest.find('"') {
                        let linked = &rest[..end];
                        if linked.contains("vegamovies") && !linked.contains(&final_origin) {
                            hop_origin = super::extractors::base_origin(linked);
                        }
                    }
                }
                let re_url = format!("{hop_origin}/?re=vg&t=2");
                if let Ok(re_resp) = client.get(&re_url).send().await {
                    let live = super::extractors::base_origin(re_resp.url().as_str());
                    if !live.is_empty() && live != hop_origin {
                        candidate = live;
                    }
                }
            } else if !final_origin.is_empty() {
                candidate = final_origin;
            }
        }
    }

    if let Ok(mut guard) = VEGA_LIVE_CACHE.lock() {
        *guard = Some((candidate.clone(), std::time::Instant::now()));
    }
    candidate
}
