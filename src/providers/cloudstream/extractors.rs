use super::urls::resolve_base_url;
use crate::providers::models::ResolutionIntent;
use base64::{Engine as _, engine::general_purpose};
use reqwest::Url;
use scraper::{Html, Selector};
use std::sync::LazyLock;

pub type ResolvedCandidate = (String, String, Vec<(String, String)>);

static SEL_ANCHOR: LazyLock<Selector> = LazyLock::new(|| Selector::parse("a[href]").unwrap());
static SEL_GDFLIX_ANCHORS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.text-center a[href]").unwrap());
static SEL_BTN_SUCCESS: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("a.btn-success[href]").unwrap());
static SEL_CARD_BODY_A: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.card-body a[href]").unwrap());
static SEL_VCLOUD_BTN: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("h2 a.btn[href], a.btn[href]").unwrap());
static SEL_VCLOUD_VD: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("div.vd > center > a[href]").unwrap());
static SEL_LANDING_INPUT: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("form#landing input[name]").unwrap());
static SEL_LANDING_FORM: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("form#landing").unwrap());
static SEL_META_REFRESH: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("meta[http-equiv=refresh]").unwrap());

pub fn decode_base64_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace("\\/", "/");
    let bytes = general_purpose::STANDARD
        .decode(trimmed.as_bytes())
        .or_else(|_| general_purpose::URL_SAFE.decode(trimmed.as_bytes()))
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(trimmed.as_bytes()))
        .ok()?;
    String::from_utf8(bytes).ok()
}

pub fn base_origin(url: &str) -> String {
    if let Ok(parsed) = Url::parse(url) {
        if let Some(host) = parsed.host_str() {
            return format!("{}://{}", parsed.scheme(), host);
        }
    }
    url.to_string()
}

pub fn fix_url(url: &str, domain: &str) -> String {
    let u = url.trim();
    if u.is_empty() {
        return String::new();
    }
    if u.starts_with("http://") || u.starts_with("https://") {
        return u.to_string();
    }
    if u.starts_with("//") {
        return format!("https:{u}");
    }
    let dom = domain.trim_end_matches('/');
    if u.starts_with('/') {
        format!("{dom}{u}")
    } else {
        format!("{dom}/{u}")
    }
}

pub fn is_direct_media_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains(".mp4")
        || lower.contains(".mkv")
        || lower.contains(".m3u8")
        || lower.contains(".webm")
        || lower.contains("/api/file/")
}

pub async fn bypass_sidexfee(client: &reqwest::Client, url_or_id: &str) -> Option<String> {
    let id = if url_or_id.contains("id=") {
        url_or_id.split("id=").last()?.trim()
    } else {
        url_or_id.trim()
    };
    if id.is_empty() {
        return None;
    }
    let target = format!("https://web.sidexfee.com/?id={id}");
    let text = client.get(&target).send().await.ok()?.text().await.ok()?;
    let marker = "\"link\":\"";
    let start = text.find(marker)? + marker.len();
    let end = text[start..].find('"')? + start;
    let encoded = &text[start..end];
    decode_base64_str(encoded)
}

pub async fn bypass_unblocked(client: &reqwest::Client, url: &str) -> Option<String> {
    let host = base_origin(url);
    let html1 = client.get(url).send().await.ok()?.text().await.ok()?;
    let (mut form_url, mut form_data) = extract_landing_form(&html1)?;

    for _ in 0..2 {
        let resp = client
            .post(&form_url)
            .form(&form_data)
            .send()
            .await
            .ok()?
            .text()
            .await
            .ok()?;
        if let Some((next_url, next_data)) = extract_landing_form(&resp) {
            form_url = next_url;
            form_data = next_data;
        } else {
            if let Some(sk_pos) = resp.find("?go=") {
                let rest = &resp[sk_pos + 4..];
                let sk_end = rest.find(['"', '\'', '&']).unwrap_or(rest.len());
                let sk_token = &rest[..sk_end];
                let wp_http2 = form_data
                    .iter()
                    .find(|(k, _)| k == "_wp_http2")
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("");
                let go_url = format!("{host}?go={sk_token}");
                let go_html = client
                    .get(&go_url)
                    .header("Cookie", format!("{sk_token}={wp_http2}"))
                    .send()
                    .await
                    .ok()?
                    .text()
                    .await
                    .ok()?;
                let refresh = {
                    let doc = Html::parse_document(&go_html);
                    doc.select(&SEL_META_REFRESH)
                        .next()
                        .and_then(|el| el.value().attr("content"))
                        .and_then(|c| c.split("url=").nth(1))
                        .map(str::trim)
                        .map(str::to_string)
                }?;
                let final_html = client.get(&refresh).send().await.ok()?.text().await.ok()?;
                if let Some(r_pos) = final_html.find("replace(\"") {
                    let after = &final_html[r_pos + 9..];
                    if let Some(r_end) = after.find("\")") {
                        let path = &after[..r_end];
                        if path != "/404" {
                            return Some(fix_url(path, &base_origin(&refresh)));
                        }
                    }
                }
            }
            break;
        }
    }
    None
}

fn extract_landing_form(html: &str) -> Option<(String, Vec<(String, String)>)> {
    let doc = Html::parse_document(html);
    let action = doc
        .select(&SEL_LANDING_FORM)
        .next()?
        .value()
        .attr("action")?
        .to_string();
    let inputs = doc
        .select(&SEL_LANDING_INPUT)
        .filter_map(|el| {
            let name = el.value().attr("name")?.to_string();
            let val = el.value().attr("value").unwrap_or("").to_string();
            Some((name, val))
        })
        .collect::<Vec<_>>();
    if action.is_empty() {
        None
    } else {
        Some((action, inputs))
    }
}

pub async fn resolve_mirror_url(
    client: &reqwest::Client,
    raw_url: &str,
    intent: ResolutionIntent,
) -> Result<Vec<ResolvedCandidate>, String> {
    let mut current = raw_url.trim().to_string();
    if current.is_empty() {
        return Err("Empty mirror URL".to_string());
    }

    if current.contains("sidexfee.com") {
        if let Some(decoded) = bypass_sidexfee(client, &current).await {
            current = decoded;
        }
    } else if current.contains("unblocked") {
        if let Some(decoded) = bypass_unblocked(client, &current).await {
            current = decoded;
        }
    }

    let lower = current.to_ascii_lowercase();

    if lower.contains("fastdlserver") {
        let no_redir = crate::net::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| client.clone());
        if let Ok(resp) = no_redir.get(&current).send().await
            && let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
        {
            current = fix_url(loc, &base_origin(&current));
        }
    }

    let lower = current.to_ascii_lowercase();
    if lower.contains("gdflix") || lower.contains("gdlink") {
        return resolve_gdflix(client, &current, intent).await;
    }
    if lower.contains("driveleech") || lower.contains("driveseed") {
        return resolve_driveleech(client, &current, intent).await;
    }
    if lower.contains("vcloud") {
        return resolve_vcloud(client, &current, intent).await;
    }
    if lower.contains("hubcloud") || lower.contains("gamerxyt") {
        if let Ok(cands) =
            crate::providers::fourkhdhub::hubcloud::resolve(client, &current, intent).await
        {
            return Ok(cands);
        }
        return resolve_vcloud(client, &current, intent).await;
    }
    if lower.contains("hubdrive") {
        return crate::providers::fourkhdhub::hubcloud::resolve_hubdrive(client, &current, intent)
            .await
            .map_err(|e| e.to_string());
    }
    if lower.contains("pixeldrain") || lower.contains("pixeldra") {
        let origin = base_origin(&current);
        let final_url = if lower.contains("download") {
            current
        } else {
            let file_id = current.rsplit('/').next().unwrap_or("");
            format!("{origin}/api/file/{file_id}?download")
        };
        return Ok(vec![(final_url, "PixelDrain".to_string(), Vec::new())]);
    }

    if is_direct_media_url(&current) {
        return Ok(vec![(current, "Direct".to_string(), Vec::new())]);
    }

    // Try fetching embed page and extracting direct .m3u8 / .mp4 / .mkv / .webm URLs
    if let Ok(resp) = client
        .get(&current)
        .header("Referer", base_origin(&current))
        .send()
        .await
    {
        let final_url = resp.url().to_string();
        if is_direct_media_url(&final_url) {
            return Ok(vec![(final_url, "Direct".to_string(), Vec::new())]);
        }
        if let Ok(body) = resp.text().await {
            let unescaped = body.replace("\\/", "/");
            let mut extracted = Vec::new();
            for ext in [".m3u8", ".mp4", ".mkv", ".webm"] {
                let mut search_from = 0usize;
                while let Some(pos) = unescaped[search_from..].find(ext) {
                    let abs_ext = search_from + pos;
                    let before = &unescaped[..abs_ext];
                    if let Some(http_start) = before.rfind("http") {
                        let candidate_tail = &unescaped[http_start..];
                        let end = candidate_tail
                            .find(['"', '\'', ' ', '<', '>', '\\', '\n', '\r'])
                            .unwrap_or(candidate_tail.len());
                        let media_url = candidate_tail[..end].to_string();
                        if media_url.starts_with("http")
                            && !extracted
                                .iter()
                                .any(|(u, _, _): &ResolvedCandidate| u == &media_url)
                        {
                            extracted.push((
                                media_url,
                                format!("Stream ({})", ext.trim_start_matches('.').to_uppercase()),
                                vec![("Referer".to_string(), base_origin(&current))],
                            ));
                        }
                    }
                    search_from = abs_ext + ext.len();
                    if extracted.len() >= 4 {
                        break;
                    }
                }
                if extracted.len() >= 4 {
                    break;
                }
            }
            if !extracted.is_empty() {
                return Ok(extracted);
            }
        }
    }

    Err(format!("No playable stream found at {}", base_origin(&current)))
}

async fn resolve_gdflix(
    client: &reqwest::Client,
    url: &str,
    _intent: ResolutionIntent,
) -> Result<Vec<ResolvedCandidate>, String> {
    let mut base = base_origin(url);
    let latest = resolve_base_url(client, "gdflix").await;
    let mut target = url.to_string();
    if !latest.is_empty() && base != latest {
        target = target.replace(&base, &latest);
        base = latest;
    }

    let html = client
        .get(&target)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;

    let anchors = {
        let doc = Html::parse_document(&html);
        doc.select(&SEL_GDFLIX_ANCHORS)
            .filter_map(|el| {
                let href = el.value().attr("href")?.trim().to_string();
                let text = el.text().collect::<String>().trim().to_string();
                Some((text, href))
            })
            .collect::<Vec<_>>()
    };

    let no_redir = crate::net::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| client.clone());

    let mut out: Vec<ResolvedCandidate> = Vec::new();
    for (text, href) in anchors {
        if href.is_empty() || href.starts_with('#') {
            continue;
        }
        let lower_href = href.to_ascii_lowercase();
        if text.contains("FSL V2") {
            out.push((href, "GDFlix [FSL V2]".to_string(), Vec::new()));
        } else if text.contains("DIRECT DL") || text.contains("DIRECT SERVER") {
            out.push((href, "GDFlix [Direct]".to_string(), Vec::new()));
        } else if text.contains("CLOUD DOWNLOAD") {
            out.push((href, "GDFlix [Cloud]".to_string(), Vec::new()));
        } else if lower_href.contains("pixeldra") {
            let origin = base_origin(&href);
            let final_url = if lower_href.contains("download") {
                href
            } else {
                let id = href.rsplit('/').next().unwrap_or("");
                format!("{origin}/api/file/{id}?download")
            };
            out.push((final_url, "GDFlix [PixelDrain]".to_string(), Vec::new()));
        } else if text.contains("FAST CLOUD") {
            let page_url = fix_url(&href, &base);
            if let Ok(sub_html) = client.get(&page_url).send().await
                && let Ok(sub_text) = sub_html.text().await
            {
                let sub_doc = Html::parse_document(&sub_text);
                if let Some(dlink) = sub_doc
                    .select(&SEL_CARD_BODY_A)
                    .next()
                    .and_then(|e| e.value().attr("href"))
                    .filter(|s| !s.is_empty())
                {
                    out.push((
                        dlink.to_string(),
                        "GDFlix [Fast Cloud]".to_string(),
                        Vec::new(),
                    ));
                }
            }
        } else if text.contains("GD Index") {
            let cf_base = fix_url(&href, &base);
            for t in [1, 2] {
                if let Ok(resp) = client.get(format!("{cf_base}?type={t}")).send().await
                    && let Ok(sub_text) = resp.text().await
                {
                    let sub_doc = Html::parse_document(&sub_text);
                    for a in sub_doc.select(&SEL_BTN_SUCCESS) {
                        if let Some(src) = a.value().attr("href") {
                            out.push((src.to_string(), "GDFlix [CF]".to_string(), Vec::new()));
                        }
                    }
                }
            }
        } else if text.contains("Instant DL") {
            if let Ok(resp) = no_redir.get(&href).send().await
                && let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
            {
                let clean = loc.split("url=").nth(1).unwrap_or(loc);
                if !clean.is_empty() {
                    out.push((clean.to_string(), "GDFlix [Instant]".to_string(), Vec::new()));
                }
            }
        }
    }

    if out.is_empty() {
        if html.contains("_cf_chl_opt") || html.contains("Just a moment") {
            Err("GDFlix blocked by Cloudflare challenge".to_string())
        } else {
            Err("No playable GDFlix mirrors found".to_string())
        }
    } else {
        Ok(out)
    }
}

async fn resolve_driveleech(
    client: &reqwest::Client,
    url: &str,
    _intent: ResolutionIntent,
) -> Result<Vec<ResolvedCandidate>, String> {
    let base = base_origin(url);
    let mut html = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;

    if url.contains("r?key=")
        && let Some(pos) = html.find("replace(\"")
    {
        let rest = &html[pos + 9..];
        if let Some(end) = rest.find("\")") {
            let next_path = &rest[..end];
            let next_url = fix_url(next_path, &base);
            if let Ok(resp) = client.get(&next_url).send().await
                && let Ok(body) = resp.text().await
            {
                html = body;
            }
        }
    }

    let anchors = {
        let doc = Html::parse_document(&html);
        doc.select(&SEL_GDFLIX_ANCHORS)
            .filter_map(|el| {
                let href = el.value().attr("href")?.trim().to_string();
                let text = el.text().collect::<String>().trim().to_string();
                Some((text, href))
            })
            .collect::<Vec<_>>()
    };

    let no_redir = crate::net::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| client.clone());

    let mut out: Vec<ResolvedCandidate> = Vec::new();
    for (text, href) in anchors {
        if href.is_empty() || href.starts_with('#') {
            continue;
        }
        if text.contains("Cloud Download") {
            out.push((href, "Driveleech [Cloud]".to_string(), Vec::new()));
        } else if text.contains("Instant Download") {
            if let Ok(resp) = no_redir.get(&href).send().await
                && let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
            {
                let clean = loc.split("?url=").nth(1).unwrap_or(loc);
                if !clean.is_empty() {
                    out.push((
                        clean.to_string(),
                        "Driveleech [Instant]".to_string(),
                        Vec::new(),
                    ));
                }
            }
        } else if text.contains("Resume Cloud") {
            let target = fix_url(&href, &base);
            if let Ok(resp) = client.get(&target).send().await
                && let Ok(sub_html) = resp.text().await
            {
                let sub_doc = Html::parse_document(&sub_html);
                if let Some(link) = sub_doc
                    .select(&SEL_BTN_SUCCESS)
                    .next()
                    .and_then(|e| e.value().attr("href"))
                {
                    out.push((
                        link.to_string(),
                        "Driveleech [Resume]".to_string(),
                        Vec::new(),
                    ));
                }
            }
        } else if text.contains("Direct Links") {
            let cf_base = fix_url(&href, &base);
            for t in ["1", "2"] {
                if let Ok(resp) = client.get(format!("{cf_base}?type={t}")).send().await
                    && let Ok(sub_html) = resp.text().await
                {
                    let sub_doc = Html::parse_document(&sub_html);
                    for a in sub_doc.select(&SEL_BTN_SUCCESS) {
                        if let Some(link) = a.value().attr("href") {
                            out.push((link.to_string(), "Driveleech [CF]".to_string(), Vec::new()));
                        }
                    }
                }
            }
        }
    }

    if out.is_empty() {
        Err("No playable Driveleech mirrors found".to_string())
    } else {
        Ok(out)
    }
}

async fn resolve_vcloud(
    client: &reqwest::Client,
    url: &str,
    _intent: ResolutionIntent,
) -> Result<Vec<ResolvedCandidate>, String> {
    let mut base = base_origin(url);
    let key = if url.contains("hubcloud") {
        "hubcloud"
    } else {
        "vcloud"
    };
    let latest = resolve_base_url(client, key).await;
    let mut target = url.to_string();
    if !latest.is_empty() && base != latest {
        target = target.replace(&base, &latest);
        base = latest;
    }

    let html = client
        .get(&target)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;

    let next_link = if target.contains("/video/") {
        let doc = Html::parse_document(&html);
        doc.select(&SEL_VCLOUD_VD)
            .next()
            .and_then(|el| el.value().attr("href"))
            .map(str::to_string)
            .unwrap_or_default()
    } else if target.contains("vcloud") {
        extract_double_atob(&html)
            .or_else(|| extract_var_url(&html))
            .unwrap_or_default()
    } else {
        extract_var_url(&html).unwrap_or_default()
    };

    let next_url = if next_link.is_empty() {
        target.clone()
    } else {
        fix_url(&next_link, &base)
    };

    let final_html = if next_url != target {
        client
            .get(&next_url)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .text()
            .await
            .map_err(|e| e.to_string())?
    } else {
        html
    };

    let pxl_var = extract_pxl_var(&final_html);
    let btns = {
        let doc = Html::parse_document(&final_html);
        doc.select(&SEL_VCLOUD_BTN)
            .filter_map(|el| {
                let href = el.value().attr("href")?.trim().to_string();
                let text = el.text().collect::<String>().trim().to_string();
                Some((text, href))
            })
            .collect::<Vec<_>>()
    };

    let no_redir = crate::net::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| client.clone());

    let mut out: Vec<ResolvedCandidate> = Vec::new();
    for (text, href) in btns {
        if href.is_empty() || href.starts_with('#') {
            continue;
        }
        let lower_href = href.to_ascii_lowercase();
        if text.contains("FSL Server") || text.contains("FSLv2") {
            out.push((href, "VCloud [FSL]".to_string(), Vec::new()));
        } else if text.contains("Mega Server") {
            out.push((href, "VCloud [Mega]".to_string(), Vec::new()));
        } else if text.contains("Download File") {
            out.push((href, "VCloud [Direct]".to_string(), Vec::new()));
        } else if text.contains("BuzzServer") {
            let dl_url = format!("{}/download", href.trim_end_matches('/'));
            if let Ok(resp) = no_redir
                .get(&dl_url)
                .header("Referer", &href)
                .send()
                .await
                && let Some(hx) = resp
                    .headers()
                    .get("hx-redirect")
                    .and_then(|v| v.to_str().ok())
            {
                let full = fix_url(hx, &base_origin(&href));
                if !full.is_empty() {
                    out.push((full, "VCloud [Buzz]".to_string(), Vec::new()));
                }
            }
        } else if lower_href.contains("pixeldra") {
            let pxl = pxl_var.as_deref().unwrap_or(&href);
            let origin = base_origin(pxl);
            let final_url = if pxl.to_ascii_lowercase().contains("download") {
                pxl.to_string()
            } else {
                let id = pxl.rsplit('/').next().unwrap_or("");
                format!("{origin}/api/file/{id}?download")
            };
            out.push((final_url, "VCloud [PixelDrain]".to_string(), Vec::new()));
        } else if text.contains("10Gbps") {
            let mut cur = href;
            for _ in 0..5 {
                if let Ok(resp) = no_redir.head(&cur).send().await
                    && let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
                {
                    cur = fix_url(loc, &base_origin(&cur));
                } else {
                    break;
                }
            }
            let clean = cur.split("link=").nth(1).unwrap_or(&cur);
            if !clean.is_empty() && clean.starts_with("http") {
                out.push((clean.to_string(), "VCloud [10Gbps]".to_string(), Vec::new()));
            }
        }
    }

    if out.is_empty() {
        // Fallback: grab any direct http link on page
        let doc = Html::parse_document(&final_html);
        for el in doc.select(&SEL_ANCHOR) {
            if let Some(href) = el.value().attr("href")
                && href.starts_with("http")
                && is_direct_media_url(href)
            {
                out.push((href.to_string(), "VCloud".to_string(), Vec::new()));
            }
        }
    }

    if out.is_empty() {
        Err("No playable VCloud mirrors found".to_string())
    } else {
        Ok(out)
    }
}

fn extract_double_atob(html: &str) -> Option<String> {
    let idx = html.find("atob(")?;
    let rest = &html[idx..];
    let q_start = rest.find(['\'', '"'])? + 1;
    let inner = &rest[q_start..];
    let q_end = inner.find(['\'', '"'])?;
    let b64 = &inner[..q_end];
    let first = decode_base64_str(b64)?;
    decode_base64_str(&first).or(Some(first))
}

fn extract_var_url(html: &str) -> Option<String> {
    for pat in ["var url = '", "var url = \"", "var url='", "var url=\""] {
        if let Some(pos) = html.find(pat) {
            let rest = &html[pos + pat.len()..];
            let end = rest.find(['\'', '"'])?;
            let val = rest[..end].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn extract_pxl_var(html: &str) -> Option<String> {
    for pat in ["var pxl = '", "var pxl = \"", "var pxl='", "var pxl=\""] {
        if let Some(pos) = html.find(pat) {
            let rest = &html[pos + pat.len()..];
            let end = rest.find(['\'', '"'])?;
            let val = rest[..end].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}
