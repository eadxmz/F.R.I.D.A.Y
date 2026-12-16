use anyhow::{bail, Context, Result};
use std::collections::{BTreeSet, HashMap};
use std::ptr;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DISABLE_COOKIES,
    WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub struct PrivateSearchReport {
    pub summary: String,
    pub key_points: Vec<String>,
    pub hits: Vec<SearchHit>,
    pub source_note: String,
}

impl Drop for PrivateSearchReport {
    fn drop(&mut self) {
        wipe_string(&mut self.summary);
        for p in &mut self.key_points {
            wipe_string(p);
        }
        for h in &mut self.hits {
            wipe_string(&mut h.title);
            wipe_string(&mut h.url);
            wipe_string(&mut h.snippet);
        }
        wipe_string(&mut self.source_note);
    }
}

struct EphemeralBytes(Vec<u8>);
impl Drop for EphemeralBytes {
    fn drop(&mut self) {
        for b in &mut self.0 {
            unsafe { ptr::write_volatile(b, 0) };
        }
    }
}

fn wipe_string(s: &mut String) {
    unsafe {
        let bytes = s.as_bytes_mut();
        for b in bytes {
            ptr::write_volatile(b, 0);
        }
    }
    s.clear();
}

pub fn normalize_search_query(raw: &str) -> String {
    let trimmed = raw.trim();
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut prev = '\0';
    let mut run = 0usize;
    for ch in trimmed.chars() {
        if ch.is_alphabetic() && ch.to_lowercase().next() == Some(prev) {
            run += 1;
            if run <= 2 {
                collapsed.push(ch);
            }
        } else {
            prev = ch.to_lowercase().next().unwrap_or(ch);
            run = 1;
            collapsed.push(ch);
        }
    }
    let words: Vec<String> = collapsed
        .split_whitespace()
        .filter(|w| !matches!(w.to_lowercase().as_str(), "pls" | "plz" | "uh" | "um" | "bro"))
        .map(|w| {
            let lw = w.to_lowercase();
            match lw.as_str() {
                "nahh" => "nah".into(),
                "whatt" => "what".into(),
                "whyy" => "why".into(),
                "hii" => "hi".into(),
                _ => w.to_string(),
            }
        })
        .collect();
    words.join(" ")
}

pub fn search_ephemeral(query: &str, searxng_base: Option<&str>) -> Result<PrivateSearchReport> {
    let q_owned = normalize_search_query(query);
    let q = q_owned.trim();
    if q.is_empty() {
        bail!("Specify a private search query");
    }
    let lower = q.to_lowercase();

    // Casual non-informational exclamations resolve locally without hammering web endpoints
    if matches!(
        lower.as_str(),
        "nah" | "nope" | "lol" | "haha" | "hm" | "hmm" | "bruh" | "idk" | "k"
    ) {
        return Ok(PrivateSearchReport {
            summary: format!("No search needed for casual remark '{}'.", q),
            key_points: vec![format!(
                "Normalized noisy query '{}' -> '{}' locally with zero web trace.",
                query.trim(),
                q
            )],
            hits: Vec::new(),
            source_note: "Ephemeral local query normalizer (zero history)".into(),
        });
    }

    // 1. Direct specialized endpoints (docs.rs / MDN / Wiktionary / PubChem / SearXNG)
    if let Some(crate_name) = lower.strip_prefix("docs.rs ").or_else(|| lower.strip_prefix("docsrs ")) {
        return fetch_docs_rs(crate_name.trim());
    }
    if let Some(word) = lower.strip_prefix("define ") {
        if let Ok(rep) = fetch_wiktionary_or_wiki(word.trim()) {
            return Ok(rep);
        }
    }
    if let Some(topic) = lower.strip_prefix("mdn ") {
        if let Ok(rep) = fetch_mdn(topic.trim()) {
            return Ok(rep);
        }
    }
    if let Some(base) = searxng_base {
        if !base.trim().is_empty() {
            if let Ok(rep) = fetch_searxng(base.trim(), q) {
                return Ok(rep);
            }
        }
    }

    // 2. Parallel Multi-Provider Zero-History Fallback Chain (capped at 2.5s per request)
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut seen_urls: BTreeSet<String> = BTreeSet::new();
    let mut corpus = String::new();
    let mut source_tags: Vec<&'static str> = Vec::new();

    let (wiki_res, wiki_search_res, ddg_ia_res, ddg_lite_res, ddg_html_res, se_res, brave_res) =
        std::thread::scope(|s| {
            let h_wiki = s.spawn(|| {
                fetch_wikipedia_summary(q).or_else(|_| fetch_wikipedia_opensearch(q))
            });
            let h_wiki_search = s.spawn(|| fetch_wikipedia_search_api(q));
            let h_ddg_ia = s.spawn(|| fetch_ddg_instant_answer(q));
            let h_ddg_lite = s.spawn(|| fetch_ddg_lite(q));
            let h_ddg_html = s.spawn(|| {
                let u = format!("https://html.duckduckgo.com/html/?q={}", url_encode(q));
                winhttp_get_text(&u).map(|html| parse_duckduckgo_html(&html))
            });
            let h_se = s.spawn(|| fetch_stackexchange(q));
            let h_brave = s.spawn(|| fetch_brave_html_fallback(q));
            (
                h_wiki.join().ok().and_then(|r| r.ok()),
                h_wiki_search.join().ok().and_then(|r| r.ok()),
                h_ddg_ia.join().ok().and_then(|r| r.ok()),
                h_ddg_lite.join().ok().and_then(|r| r.ok()),
                h_ddg_html.join().ok().and_then(|r| r.ok()),
                h_se.join().ok().and_then(|r| r.ok()),
                h_brave.join().ok().and_then(|r| r.ok()),
            )
        });

    if let Some((wiki_title, wiki_url, wiki_extract)) = wiki_res {
        if !wiki_extract.is_empty() && seen_urls.insert(wiki_url.clone()) {
            corpus.push_str(&wiki_extract);
            corpus.push_str(". ");
            hits.push(SearchHit {
                title: format!("Wikipedia: {}", wiki_title),
                url: wiki_url,
                snippet: wiki_extract,
            });
            source_tags.push("Wikipedia");
        }
    }
    if let Some(ws_hits) = wiki_search_res {
        if !ws_hits.is_empty() && !source_tags.contains(&"Wikipedia") {
            source_tags.push("Wikipedia Search");
        }
        for h in ws_hits {
            if seen_urls.insert(h.url.clone()) {
                if !h.snippet.is_empty() {
                    corpus.push_str(&h.snippet);
                    corpus.push_str(". ");
                }
                hits.push(h);
            }
        }
    }
    if let Some((ddg_title, ddg_url, ddg_abs)) = ddg_ia_res {
        if !ddg_abs.is_empty() {
            corpus.push_str(&ddg_abs);
            corpus.push_str(". ");
            if ddg_url.is_empty() || seen_urls.insert(ddg_url.clone()) {
                hits.push(SearchHit {
                    title: ddg_title,
                    url: ddg_url,
                    snippet: ddg_abs,
                });
            }
            source_tags.push("DuckDuckGo IA");
        }
    }
    if let Some(lite_hits) = ddg_lite_res {
        if !lite_hits.is_empty() {
            source_tags.push("DuckDuckGo Lite");
            for h in lite_hits.into_iter().take(6) {
                if seen_urls.insert(h.url.clone()) {
                    if !h.snippet.is_empty() {
                        corpus.push_str(&h.snippet);
                        corpus.push_str(". ");
                    }
                    hits.push(h);
                }
            }
        }
    }
    if let Some(parsed) = ddg_html_res {
        if !parsed.is_empty() {
            source_tags.push("DuckDuckGo HTML");
            for h in parsed.into_iter().take(6) {
                if seen_urls.insert(h.url.clone()) {
                    if !h.snippet.is_empty() {
                        corpus.push_str(&h.snippet);
                        corpus.push_str(". ");
                    }
                    hits.push(h);
                }
            }
        }
    }
    if hits.len() < 4 {
        if let Some(se_hits) = se_res {
            if !se_hits.is_empty() {
                source_tags.push("StackExchange");
                for h in se_hits {
                    if seen_urls.insert(h.url.clone()) {
                        if !h.snippet.is_empty() {
                            corpus.push_str(&h.snippet);
                            corpus.push_str(". ");
                        }
                        hits.push(h);
                    }
                }
            }
        }
    }
    if hits.len() < 3 {
        if let Some(brave_hits) = brave_res {
            if !brave_hits.is_empty() {
                source_tags.push("Brave Web");
                for h in brave_hits.into_iter().take(4) {
                    if seen_urls.insert(h.url.clone()) {
                        if !h.snippet.is_empty() {
                            corpus.push_str(&h.snippet);
                            corpus.push_str(". ");
                        }
                        hits.push(h);
                    }
                }
            }
        }
    }

    // 3. Parallel Readability Extraction on up to 2 authoritative non-wiki hits
    let urls_to_read: Vec<String> = hits
        .iter()
        .filter(|h| !h.url.contains("wikipedia.org") && h.url.starts_with("http"))
        .map(|h| h.url.clone())
        .take(2)
        .collect();
    let mut fetched_pages = 0usize;
    if !urls_to_read.is_empty() {
        let extracted_pages: Vec<String> = std::thread::scope(|s| {
            let handles: Vec<_> = urls_to_read
                .iter()
                .map(|u| s.spawn(move || winhttp_get_text(u).ok().map(|h| extract_readability_text(&h))))
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok().flatten())
                .filter(|txt| txt.len() > 140)
                .collect()
        });
        for clean_text in extracted_pages {
            corpus.push(' ');
            corpus.push_str(&clean_text);
            fetched_pages += 1;
        }
    }
    if fetched_pages > 0 {
        source_tags.push("Readability Research");
    }

    if hits.is_empty() && corpus.trim().is_empty() {
        bail!("Private search returned no reachable results (check internet connectivity)");
    }

    let key_points = extractive_summarize_bm25(&corpus, q, 5);
    let summary = if key_points.is_empty() {
        hits.iter()
            .filter(|h| !h.snippet.is_empty())
            .take(2)
            .map(|h| h.snippet.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        key_points.join(" ")
    };

    Ok(PrivateSearchReport {
        summary,
        key_points,
        hits,
        source_note: format!(
            "Ephemeral zero-cookie RAM session ({}) — zero disk/browser history.",
            if source_tags.is_empty() {
                "Direct".to_string()
            } else {
                source_tags.join(" + ")
            }
        ),
    })
}

fn fetch_wikipedia_summary(query: &str) -> Result<(String, String, String)> {
    let clean = query
        .trim_start_matches("what is ")
        .trim_start_matches("who is ")
        .trim_start_matches("wiki ")
        .trim();
    let title_slug = clean.replace(' ', "_");
    let url = format!(
        "https://en.wikipedia.org/api/rest_v1/page/summary/{}",
        url_encode(&title_slug)
    );
    let body = winhttp_get_text(&url)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let extract = v.get("extract").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if extract.is_empty() {
        bail!("No Wikipedia extract");
    }
    let title = v.get("title").and_then(|x| x.as_str()).unwrap_or(clean).to_string();
    let page_url = v
        .get("content_urls")
        .and_then(|c| c.get("desktop"))
        .and_then(|d| d.get("page"))
        .and_then(|p| p.as_str())
        .map(strip_tracking_params)
        .unwrap_or_else(|| format!("https://en.wikipedia.org/wiki/{}", title_slug));
    Ok((title, page_url, extract))
}

fn fetch_wiktionary_or_wiki(word: &str) -> Result<PrivateSearchReport> {
    let url = format!(
        "https://en.wiktionary.org/api/rest_v1/page/definition/{}",
        url_encode(word)
    );
    if let Ok(body) = winhttp_get_text(&url) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(en) = v.get("en").and_then(|x| x.as_array()) {
                let mut defs = Vec::new();
                for entry in en.iter().take(2) {
                    let pos = entry.get("partOfSpeech").and_then(|x| x.as_str()).unwrap_or("term");
                    if let Some(arr) = entry.get("definitions").and_then(|d| d.as_array()) {
                        for item in arr.iter().take(2) {
                            if let Some(raw_def) = item.get("definition").and_then(|d| d.as_str()) {
                                let clean = strip_html_tags(raw_def);
                                if !clean.is_empty() {
                                    defs.push(format!("[{}] {}", pos, clean));
                                }
                            }
                        }
                    }
                }
                if !defs.is_empty() {
                    let link = format!("https://en.wiktionary.org/wiki/{}", url_encode(word));
                    return Ok(PrivateSearchReport {
                        summary: defs[0].clone(),
                        key_points: defs.clone(),
                        hits: vec![SearchHit {
                            title: format!("Wiktionary: {}", word),
                            url: link,
                            snippet: defs.join(" | "),
                        }],
                        source_note: "Ephemeral Wiktionary REST lookup (zero history)".into(),
                    });
                }
            }
        }
    }
    let (title, link, extract) = fetch_wikipedia_summary(word)?;
    let pts = extractive_summarize_textrank(&extract, word, 3);
    Ok(PrivateSearchReport {
        summary: extract.clone(),
        key_points: pts,
        hits: vec![SearchHit { title, url: link, snippet: extract }],
        source_note: "Ephemeral Wikipedia lookup (zero history)".into(),
    })
}

fn fetch_docs_rs(crate_name: &str) -> Result<PrivateSearchReport> {
    let clean = crate_name.split_whitespace().next().unwrap_or(crate_name);
    let url = format!("https://docs.rs/crate/{}/latest", url_encode(clean));
    let html = winhttp_get_text(&url)?;
    let text = extract_readability_text(&html);
    let pts = extractive_summarize_textrank(&text, clean, 4);
    Ok(PrivateSearchReport {
        summary: pts.first().cloned().unwrap_or_else(|| format!("docs.rs page for {}", clean)),
        key_points: pts,
        hits: vec![SearchHit {
            title: format!("docs.rs — {}", clean),
            url,
            snippet: text.chars().take(280).collect(),
        }],
        source_note: "Ephemeral docs.rs lookup (zero history)".into(),
    })
}

fn fetch_mdn(topic: &str) -> Result<PrivateSearchReport> {
    let url = format!(
        "https://developer.mozilla.org/api/v1/search?q={}",
        url_encode(topic)
    );
    let body = winhttp_get_text(&url)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let docs = v.get("documents").and_then(|d| d.as_array()).context("No MDN documents")?;
    let mut hits = Vec::new();
    let mut pts = Vec::new();
    for doc in docs.iter().take(5) {
        let title = doc.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let slug = doc.get("mdn_url").and_then(|x| x.as_str()).unwrap_or("");
        let sum = doc.get("summary").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
        if !title.is_empty() {
            let full_url = format!("https://developer.mozilla.org{}", slug);
            if !sum.is_empty() {
                pts.push(format!("{}: {}", title, sum));
            }
            hits.push(SearchHit { title, url: full_url, snippet: sum });
        }
    }
    if hits.is_empty() {
        bail!("No MDN results");
    }
    Ok(PrivateSearchReport {
        summary: pts.first().cloned().unwrap_or_default(),
        key_points: pts,
        hits,
        source_note: "Ephemeral MDN Web Docs API (zero history)".into(),
    })
}

fn fetch_searxng(base_url: &str, query: &str) -> Result<PrivateSearchReport> {
    let trimmed = base_url.trim_end_matches('/');
    let url = format!("{}/search?q={}&format=json", trimmed, url_encode(query));
    let body = winhttp_get_text(&url)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let arr = v.get("results").and_then(|r| r.as_array()).context("No SearXNG results")?;
    let mut hits = Vec::new();
    let mut corpus = String::new();
    for item in arr.iter().take(6) {
        let title = item.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let link = strip_tracking_params(item.get("url").and_then(|x| x.as_str()).unwrap_or(""));
        let content = item.get("content").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if !link.is_empty() {
            corpus.push_str(&content);
            corpus.push_str(". ");
            hits.push(SearchHit { title, url: link, snippet: content });
        }
    }
    let pts = extractive_summarize_textrank(&corpus, query, 4);
    Ok(PrivateSearchReport {
        summary: pts.first().cloned().unwrap_or_default(),
        key_points: pts,
        hits,
        source_note: "Ephemeral self-hosted SearXNG (zero history)".into(),
    })
}

#[derive(Debug, Clone)]
pub struct WikiTopicDetail {
    pub title: String,
    pub url: String,
    pub lead: String,
    pub sections: Vec<(String, String)>,
}

pub fn url_encode_pub(s: &str) -> String {
    url_encode(s)
}

pub fn fetch_url_bytes_ephemeral(url: &str, max_bytes: usize) -> Result<Vec<u8>> {
    winhttp_get_bytes(url, max_bytes)
}

pub fn fetch_wikipedia_topic_detail(topic: &str) -> Result<WikiTopicDetail> {
    let (resolved_title, resolved_url, summary_lead) = fetch_wikipedia_summary(topic)
        .or_else(|_| fetch_wikipedia_opensearch(topic))?;

    let api_url = format!(
        "https://en.wikipedia.org/w/api.php?action=query&prop=extracts&explaintext=1&exsectionformat=wiki&exchars=5500&titles={}&format=json&redirects=1",
        url_encode(&resolved_title.replace(' ', "_"))
    );
    let mut lead = summary_lead;
    let mut sections: Vec<(String, String)> = Vec::new();

    if let Ok(raw) = winhttp_get_text(&api_url) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(pages) = v.get("query").and_then(|q| q.get("pages")).and_then(|p| p.as_object()) {
                for (_, page) in pages {
                    if let Some(ext) = page.get("extract").and_then(|x| x.as_str()) {
                        let parsed = parse_wiki_plain_sections(ext);
                        if !parsed.0.is_empty() {
                            lead = parsed.0;
                        }
                        sections = parsed.1;
                        break;
                    }
                }
            }
        }
    }

    Ok(WikiTopicDetail {
        title: resolved_title,
        url: resolved_url,
        lead,
        sections,
    })
}

fn parse_wiki_plain_sections(extract: &str) -> (String, Vec<(String, String)>) {
    let mut lead_lines = Vec::new();
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut cur_heading: Option<String> = None;
    let mut cur_body = Vec::new();

    for raw_line in extract.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("==") && line.ends_with("==") && line.len() > 5 {
            if let Some(h) = cur_heading.take() {
                let body = cur_body.join(" ");
                if !body.is_empty() {
                    sections.push((h, body));
                }
                cur_body.clear();
            }
            let h = line.trim_matches('=').trim().to_string();
            let h_low = h.to_lowercase();
            if matches!(
                h_low.as_str(),
                "see also" | "references" | "external links" | "further reading" | "notes"
            ) {
                cur_heading = None;
            } else {
                cur_heading = Some(h);
            }
        } else if let Some(ref _h) = cur_heading {
            cur_body.push(line.to_string());
        } else if cur_heading.is_none() && sections.is_empty() {
            lead_lines.push(line.to_string());
        }
    }
    if let Some(h) = cur_heading {
        let body = cur_body.join(" ");
        if !body.is_empty() {
            sections.push((h, body));
        }
    }
    (lead_lines.join(" "), sections)
}

fn fetch_wikipedia_opensearch(query: &str) -> Result<(String, String, String)> {
    let clean = query
        .trim_start_matches("what is ")
        .trim_start_matches("explain ")
        .trim();
    let url = format!(
        "https://en.wikipedia.org/w/api.php?action=opensearch&search={}&limit=2&namespace=0&format=json",
        url_encode(clean)
    );
    let body = winhttp_get_text(&url)?;
    let arr: Vec<serde_json::Value> = serde_json::from_str(&body)?;
    let title = arr.get(1).and_then(|a| a.get(0)).and_then(|s| s.as_str()).context("No wiki title")?.to_string();
    let link = arr.get(3).and_then(|a| a.get(0)).and_then(|s| s.as_str()).unwrap_or("").to_string();
    if let Ok((t, u, ext)) = fetch_wikipedia_summary(&title) {
        return Ok((t, u, ext));
    }
    Ok((title.clone(), link, format!("Wikipedia article: {}", title)))
}

pub fn parse_ddg_instant_json(json_str: &str) -> Option<(String, String, String)> {
    let v: serde_json::Value = serde_json::from_str(json_str).ok()?;
    let abs = v.get("AbstractText").and_then(|x| x.as_str()).unwrap_or("").trim();
    if !abs.is_empty() {
        let heading = v.get("Heading").and_then(|x| x.as_str()).unwrap_or("DuckDuckGo Summary").to_string();
        let url = v.get("AbstractURL").and_then(|x| x.as_str()).map(strip_tracking_params).unwrap_or_default();
        return Some((heading, url, abs.to_string()));
    }
    let ans = v.get("Answer").and_then(|x| x.as_str()).unwrap_or("").trim();
    if !ans.is_empty() {
        return Some(("DuckDuckGo Instant Answer".into(), String::new(), ans.to_string()));
    }
    None
}

fn fetch_ddg_instant_answer(query: &str) -> Result<(String, String, String)> {
    let url = format!(
        "https://api.duckduckgo.com/?q={}&format=json&no_html=1&skip_disambig=1",
        url_encode(query)
    );
    let body = winhttp_get_text(&url)?;
    parse_ddg_instant_json(&body).context("No DDG instant abstract")
}

fn fetch_stackexchange(query: &str) -> Result<Vec<SearchHit>> {
    let ql = query.to_lowercase();
    let site = if ql.contains("physics") || ql.contains("velocity") || ql.contains("optics") || ql.contains("ohm") {
        "physics"
    } else if ql.contains("chemistry") || ql.contains("reaction") || ql.contains("molar") || ql.contains("ph") {
        "chemistry"
    } else {
        "stackoverflow"
    };
    let url = format!(
        "https://api.stackexchange.com/2.3/search/advanced?order=desc&sort=relevance&site={}&pagesize=3&q={}",
        site,
        url_encode(query)
    );
    let body = winhttp_get_text(&url)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let items = v.get("items").and_then(|x| x.as_array()).context("No SE items")?;
    let mut hits = Vec::new();
    for item in items.iter().take(3) {
        let title = strip_html_tags(item.get("title").and_then(|x| x.as_str()).unwrap_or(""));
        let link = strip_tracking_params(item.get("link").and_then(|x| x.as_str()).unwrap_or(""));
        let score = item.get("score").and_then(|x| x.as_i64()).unwrap_or(0);
        if !title.is_empty() && !link.is_empty() {
            hits.push(SearchHit {
                title: format!("[{}] {}", site, title),
                url: link,
                snippet: format!("Community score {} — {}", score, title),
            });
        }
    }
    Ok(hits)
}

fn fetch_brave_html_fallback(query: &str) -> Result<Vec<SearchHit>> {
    let url = format!("https://search.brave.com/search?q={}&source=web", url_encode(query));
    let html = winhttp_get_text(&url)?;
    let mut hits = Vec::new();
    for chunk in html.split("href=\"https://").skip(1).take(12) {
        let link_end = chunk.find('"').unwrap_or(0);
        if link_end == 0 {
            continue;
        }
        let raw_url = format!("https://{}", &chunk[..link_end]);
        if raw_url.contains("brave.com") || raw_url.contains("w3.org") {
            continue;
        }
        let clean = strip_tracking_params(&raw_url);
        let text = strip_html_tags(&chunk[link_end..].chars().take(260).collect::<String>());
        if text.split_whitespace().count() >= 4 && !hits.iter().any(|h: &SearchHit| h.url == clean) {
            hits.push(SearchHit {
                title: text.chars().take(70).collect(),
                url: clean,
                snippet: text,
            });
        }
    }
    Ok(hits)
}

fn fetch_wikipedia_search_api(query: &str) -> Result<Vec<SearchHit>> {
    let clean = query
        .trim_start_matches("what is ")
        .trim_start_matches("who is ")
        .trim_start_matches("explain ")
        .trim();
    if clean.is_empty() {
        bail!("Empty Wikipedia query");
    }
    let url = format!(
        "https://en.wikipedia.org/w/api.php?action=query&list=search&srsearch={}&srlimit=3&utf8=1&format=json",
        url_encode(clean)
    );
    let body = winhttp_get_text(&url)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    let arr = v
        .get("query")
        .and_then(|q| q.get("search"))
        .and_then(|s| s.as_array())
        .context("No Wikipedia search list")?;
    let mut hits = Vec::new();
    for item in arr.iter().take(3) {
        let title = item.get("title").and_then(|x| x.as_str()).unwrap_or("").trim();
        let snip = strip_html_tags(item.get("snippet").and_then(|x| x.as_str()).unwrap_or(""));
        if !title.is_empty() {
            hits.push(SearchHit {
                title: format!("Wikipedia: {}", title),
                url: format!("https://en.wikipedia.org/wiki/{}", url_encode(&title.replace(' ', "_"))),
                snippet: snip,
            });
        }
    }
    Ok(hits)
}

fn fetch_ddg_lite(query: &str) -> Result<Vec<SearchHit>> {
    let url = format!("https://lite.duckduckgo.com/lite/?q={}", url_encode(query));
    let html = winhttp_get_text(&url)?;
    Ok(parse_duckduckgo_lite_html(&html))
}

pub fn parse_duckduckgo_lite_html(html: &str) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = html[cursor..].find("result-link") {
        let pos = cursor + rel;
        let a_start = html[..pos].rfind("<a").unwrap_or(pos);
        let Some(a_end_rel) = html[pos..].find("</a>") else { break; };
        let a_tag = &html[a_start..pos + a_end_rel + 4];
        let href = extract_attr(a_tag, "href")
            .map(|h| decode_ddg_redirect(&decode_html_entities(&h)))
            .unwrap_or_default();
        let title = strip_html_tags(a_tag);

        let window_end = (pos + a_end_rel + 1400).min(html.len());
        let window = &html[pos + a_end_rel..window_end];
        let snippet = if let Some(sp) = window.find("result-snippet") {
            if let Some(gt) = window[sp..].find('>') {
                let after = &window[sp + gt + 1..];
                let end = after.find("</td>").or_else(|| after.find("</tr>")).unwrap_or(after.len().min(480));
                strip_html_tags(&after[..end])
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        if !href.is_empty() && !title.is_empty() && href.starts_with("http") {
            hits.push(SearchHit {
                title,
                url: strip_tracking_params(&href),
                snippet,
            });
        }
        cursor = pos + a_end_rel + 4;
        if hits.len() >= 8 {
            break;
        }
    }
    hits
}

pub fn extract_domain(url: &str) -> String {
    if let Some(rest) = url.split("://").nth(1) {
        let host = rest.split('/').next().unwrap_or(rest).trim();
        return host.trim_start_matches("www.").to_string();
    }
    "web".into()
}

pub fn format_source_card_line(hit: &SearchHit) -> String {
    let dom = extract_domain(&hit.url);
    if hit.url.is_empty() {
        format!("[{}] {}", dom, hit.title)
    } else {
        format!("[{}] {} | {}", dom, hit.title, hit.url)
    }
}

pub fn looks_like_antibot_page(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("cf-browser-verification")
        || low.contains("enable javascript and cookies to continue")
        || low.contains("checking your browser before accessing")
        || low.contains("g-recaptcha")
        || low.contains("verify you are human")
        || (low.contains("unusual traffic") && low.contains("captcha"))
}

// ---------------- Ephemeral WinHTTP Client (Zero Cookies, Zero Cache, No Referer) ----------------

fn winhttp_get_text(url: &str) -> Result<String> {
    let bytes = winhttp_get_bytes(url, 768 * 1024)?;
    let txt = String::from_utf8_lossy(&bytes).into_owned();
    if looks_like_antibot_page(&txt) {
        bail!("Anti-bot challenge detected from host; skipping cleanly");
    }
    Ok(txt)
}

fn winhttp_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>> {
    let wide_url: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = [0u16; 256];
    let mut path_buf = [0u16; 2048];
    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        ..Default::default()
    };

    unsafe {
        WinHttpCrackUrl(&wide_url, 0, &mut comps).context("Invalid URL for WinHTTP")?;
        let host_len = comps.dwHostNameLength as usize;
        let path_len = comps.dwUrlPathLength as usize;
        let host: Vec<u16> = host_buf[..host_len].iter().copied().chain(std::iter::once(0)).collect();
        let path: Vec<u16> = if path_len > 0 {
            path_buf[..path_len].iter().copied().chain(std::iter::once(0)).collect()
        } else {
            vec![b'/' as u16, 0]
        };

        let ua: Vec<u16> = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let session = WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            bail!("WinHttpOpen failed");
        }
        let _ = WinHttpSetTimeouts(session, 2000, 2500, 2500, 2500);

        let conn = WinHttpConnect(session, PCWSTR(host.as_ptr()), comps.nPort, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            bail!("WinHttpConnect failed");
        }

        let verb: Vec<u16> = "GET".encode_utf16().chain(std::iter::once(0)).collect();
        let mut flags = WINHTTP_FLAG_REFRESH;
        if comps.nScheme.0 == 2 {
            // INTERNET_SCHEME_HTTPS == 2
            flags |= WINHTTP_FLAG_SECURE;
        }
        let req = WinHttpOpenRequest(
            conn,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(), // Zero Referer header
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            bail!("WinHttpOpenRequest failed");
        }
        let _ = WinHttpSetTimeouts(req, 2000, 2500, 2500, 2500);

        // Disable cookies completely in RAM and prevent cookie persistence
        let disable_cookies = WINHTTP_DISABLE_COOKIES.to_ne_bytes();
        let _ = WinHttpSetOption(Some(req), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable_cookies));

        // Enable WinHTTP automatic gzip/deflate decompression (WINHTTP_OPTION_DECOMPRESSED = 118, ALL = 3)
        let decomp_all: u32 = 3;
        let decomp_ok = WinHttpSetOption(Some(req), 118, Some(&decomp_all.to_ne_bytes())).is_ok();
        let enc_hdr = if decomp_ok {
            "Accept-Encoding: gzip, deflate\r\n"
        } else {
            "Accept-Encoding: identity\r\n"
        };

        let hdr_str = format!(
            "Accept: text/html,application/json;q=0.9,*/*;q=0.8\r\nAccept-Language: en-US,en;q=0.9\r\n{}DNT: 1\r\nSec-GPC: 1\r\nCache-Control: no-store\r\n",
            enc_hdr
        );
        let hdrs: Vec<u16> = hdr_str.encode_utf16().collect();
        let _ = WinHttpAddRequestHeaders(req, &hdrs, WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE);

        let send_res = WinHttpSendRequest(req, None, None, 0, 0, 0)
            .and_then(|_| WinHttpReceiveResponse(req, std::ptr::null_mut()));

        if let Err(e) = send_res {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            bail!("WinHTTP request failed: {}", e);
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut idx = 0u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut core::ffi::c_void),
            &mut status_len,
            &mut idx,
        );

        let mut buf = EphemeralBytes(Vec::with_capacity(16 * 1024));
        let capped_max = max_bytes.min(8 * 1024 * 1024);
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(req, &mut avail).is_err() || avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(32768);
            if buf.0.len() + to_read > capped_max {
                break;
            }
            let start = buf.0.len();
            buf.0.resize(start + to_read, 0);
            let mut read = 0u32;
            if WinHttpReadData(
                req,
                buf.0[start..].as_mut_ptr() as *mut core::ffi::c_void,
                to_read as u32,
                &mut read,
            )
            .is_err()
                || read == 0
            {
                buf.0.truncate(start);
                break;
            }
            buf.0.truncate(start + read as usize);
        }

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(conn);
        let _ = WinHttpCloseHandle(session);

        if status_code >= 400 {
            bail!("HTTP status {}", status_code);
        }
        Ok(std::mem::take(&mut buf.0))
    }
}

// ---------------- Pure-Rust HTML Scraper, Readability & TextRank Summarizer ----------------

pub fn strip_tracking_params(raw_url: &str) -> String {
    let trimmed = raw_url.trim();
    if let Some((base, query)) = trimmed.split_once('?') {
        let kept: Vec<&str> = query
            .split('&')
            .filter(|kv| {
                let k = kv.split('=').next().unwrap_or("").to_lowercase();
                !k.starts_with("utm_")
                    && !matches!(
                        k.as_str(),
                        "fbclid" | "gclid" | "yclid" | "mc_cid" | "mc_eid" | "ref" | "ref_src" | "igshid" | "si"
                    )
            })
            .collect();
        if kept.is_empty() {
            base.to_string()
        } else {
            format!("{}?{}", base, kept.join("&"))
        }
    } else {
        trimmed.to_string()
    }
}

pub fn parse_duckduckgo_html(html: &str) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = html[cursor..].find("result__a") {
        let pos = cursor + rel;
        let a_start = html[..pos].rfind("<a").unwrap_or(pos);
        let Some(a_end_rel) = html[pos..].find("</a>") else { break; };
        let a_tag = &html[a_start..pos + a_end_rel + 4];
        let href = extract_attr(a_tag, "href").map(|h| decode_ddg_redirect(&decode_html_entities(&h))).unwrap_or_default();
        let title = strip_html_tags(a_tag);

        let search_end = (pos + a_end_rel + 1500).min(html.len());
        let window = &html[pos + a_end_rel..search_end];
        let snippet = if let Some(s_pos) = window.find("result__snippet") {
            if let Some(gt) = window[s_pos..].find('>') {
                let after = &window[s_pos + gt + 1..];
                let end = after.find("</a>").or_else(|| after.find("</div>")).unwrap_or(after.len().min(500));
                strip_html_tags(&after[..end])
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        if !href.is_empty() && !title.is_empty() && href.starts_with("http") {
            hits.push(SearchHit {
                title,
                url: strip_tracking_params(&href),
                snippet,
            });
        }
        cursor = pos + a_end_rel + 4;
        if hits.len() >= 8 {
            break;
        }
    }
    hits
}

fn decode_ddg_redirect(href: &str) -> String {
    if let Some(idx) = href.find("uddg=") {
        let rest = &href[idx + 5..];
        let enc = rest.split('&').next().unwrap_or(rest);
        return url_decode(enc);
    }
    if href.starts_with("//") {
        format!("https:{}", href)
    } else {
        href.to_string()
    }
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let needle_dq = format!("{}=\"", attr);
    if let Some(i) = tag.find(&needle_dq) {
        let rest = &tag[i + needle_dq.len()..];
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    let needle_sq = format!("{}='", attr);
    if let Some(i) = tag.find(&needle_sq) {
        let rest = &tag[i + needle_sq.len()..];
        let end = rest.find('\'')?;
        return Some(rest[..end].to_string());
    }
    None
}

pub fn extract_readability_text(html: &str) -> String {
    let cleaned = remove_noise_blocks(html);
    let mut blocks: Vec<(f64, String)> = Vec::new();
    let lower = cleaned.to_lowercase();
    let mut pos = 0;

    while let Some(rel) = lower[pos..].find("<p").or_else(|| lower[pos..].find("<article")) {
        let start = pos + rel;
        let is_article = lower[start..].starts_with("<article");
        let close_tag = if is_article { "</article>" } else { "</p>" };
        let Some(gt) = lower[start..].find('>') else { break; };
        let content_start = start + gt + 1;
        let Some(end_rel) = lower[content_start..].find(close_tag) else {
            pos = content_start;
            continue;
        };
        let raw_block = &cleaned[content_start..content_start + end_rel];
        let text = strip_html_tags(raw_block);
        let words = text.split_whitespace().count();
        if words >= 8 {
            let comma_bonus = text.matches(',').count() as f64 * 1.5;
            let link_penalty = raw_block.to_lowercase().matches("<a ").count() as f64 * 3.0;
            let score = (words as f64 + comma_bonus - link_penalty).max(0.0);
            if score > 6.0 {
                blocks.push((score, text));
            }
        }
        pos = content_start + end_rel + close_tag.len();
    }

    if blocks.is_empty() {
        return strip_html_tags(&cleaned);
    }
    blocks.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    blocks
        .into_iter()
        .take(12)
        .map(|(_, t)| t)
        .collect::<Vec<_>>()
        .join(" ")
}

fn remove_noise_blocks(html: &str) -> String {
    let mut s = html.to_string();
    for tag in ["script", "style", "noscript", "svg", "nav", "footer", "header", "aside"] {
        let open = format!("<{}", tag);
        let close = format!("</{}>", tag);
        loop {
            let lower = s.to_lowercase();
            let Some(start) = lower.find(&open) else { break; };
            if let Some(end_rel) = lower[start..].find(&close) {
                s.replace_range(start..start + end_rel + close.len(), " ");
            } else {
                break;
            }
        }
    }
    s
}

pub fn strip_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let decoded = decode_html_entities(&out);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_html_entities(s: &str) -> String {
    let mut out = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&ndash;", "-")
        .replace("&mdash;", "—");
    // Numeric decimal/hex entities
    while let Some(idx) = out.find("&#") {
        let Some(semi) = out[idx..].find(';') else { break; };
        if semi > 10 {
            break;
        }
        let code = &out[idx + 2..idx + semi];
        let parsed = if let Some(hex) = code.strip_prefix('x').or_else(|| code.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()
        } else {
            code.parse::<u32>().ok()
        };
        if let Some(ch) = parsed.and_then(char::from_u32) {
            let mut buf = [0u8; 4];
            out.replace_range(idx..idx + semi + 1, ch.encode_utf8(&mut buf));
        } else {
            break;
        }
    }
    out
}

pub fn extractive_summarize_textrank(text: &str, query: &str, top_k: usize) -> Vec<String> {
    let sentences: Vec<String> = split_sentences(text)
        .into_iter()
        .filter(|s| s.split_whitespace().count() >= 5 && s.len() <= 360)
        .take(40)
        .collect();
    if sentences.is_empty() {
        return Vec::new();
    }
    if sentences.len() <= top_k {
        return sentences;
    }

    let q_terms: BTreeSet<String> = norm_tokens(query).into_iter().collect();
    let sent_tokens: Vec<Vec<String>> = sentences.iter().map(|s| norm_tokens(s)).collect();

    // Document frequency across sentences for TF-IDF weighting
    let mut df: HashMap<String, usize> = HashMap::new();
    for toks in &sent_tokens {
        let uniq: BTreeSet<&String> = toks.iter().collect();
        for t in uniq {
            *df.entry(t.clone()).or_default() += 1;
        }
    }
    let n_docs = sentences.len() as f64;

    let tfidf_vecs: Vec<HashMap<String, f64>> = sent_tokens
        .iter()
        .map(|toks| {
            let mut tf: HashMap<String, f64> = HashMap::new();
            for t in toks {
                *tf.entry(t.clone()).or_default() += 1.0;
            }
            let len = (toks.len() as f64).max(1.0);
            for (k, v) in &mut tf {
                let idf = ((n_docs + 1.0) / (*df.get(k).unwrap_or(&1) as f64 + 1.0)).ln() + 1.0;
                *v = (*v / len) * idf;
            }
            tf
        })
        .collect();

    // Cosine similarity matrix + 12-iteration TextRank power method
    let n = sentences.len();
    let mut sim = vec![vec![0.0_f64; n]; n];
    for i in 0..n {
        for j in (i + 1)..n {
            let c = cosine_sim(&tfidf_vecs[i], &tfidf_vecs[j]);
            sim[i][j] = c;
            sim[j][i] = c;
        }
    }

    let mut ranks = vec![1.0 / n as f64; n];
    let damping = 0.85;
    for _ in 0..12 {
        let mut next = vec![(1.0 - damping) / n as f64; n];
        for i in 0..n {
            let mut contrib = 0.0;
            for j in 0..n {
                if i == j { continue; }
                let row_sum: f64 = sim[j].iter().sum();
                if row_sum > 1e-9 {
                    contrib += sim[j][i] / row_sum * ranks[j];
                }
            }
            next[i] += damping * contrib;
        }
        ranks = next;
    }

    // Query relevance + positional boost
    let mut scored: Vec<(usize, f64)> = (0..n)
        .map(|i| {
            let overlap = sent_tokens[i].iter().filter(|t| q_terms.contains(*t)).count() as f64;
            let pos_boost = 1.0 + 0.15 * (1.0 - i as f64 / n as f64);
            (i, (ranks[i] + 0.25 * overlap) * pos_boost)
        })
        .collect();

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut chosen_indices: Vec<usize> = scored.into_iter().take(top_k).map(|(i, _)| i).collect();
    chosen_indices.sort_unstable();
    chosen_indices.into_iter().map(|i| sentences[i].clone()).collect()
}

/// Upgraded BM25 + Exact-Phrase Boost sentence ranker (preserves complete sentences without truncation).
pub fn extractive_summarize_bm25(text: &str, query: &str, top_k: usize) -> Vec<String> {
    let raw_sents = split_sentences(text);
    let mut seen_norm = BTreeSet::new();
    let mut sentences = Vec::new();
    for s in raw_sents {
        let wc = s.split_whitespace().count();
        if wc >= 5 && s.len() <= 520 {
            let key = s.to_lowercase();
            if seen_norm.insert(key) {
                sentences.push(s);
            }
        }
        if sentences.len() >= 60 {
            break;
        }
    }
    if sentences.is_empty() {
        return Vec::new();
    }
    if sentences.len() <= top_k {
        return sentences;
    }

    let q_terms = norm_tokens(query);
    if q_terms.is_empty() {
        return sentences.into_iter().take(top_k).collect();
    }
    let clean_phrase = q_terms.join(" ");
    let sent_tokens: Vec<Vec<String>> = sentences.iter().map(|s| norm_tokens(s)).collect();
    let avg_dl = (sent_tokens.iter().map(|t| t.len()).sum::<usize>() as f64
        / sent_tokens.len() as f64)
        .max(1.0);
    let n_docs = sentences.len() as f64;

    let mut df: HashMap<String, usize> = HashMap::new();
    for toks in &sent_tokens {
        let uniq: BTreeSet<&String> = toks.iter().collect();
        for t in uniq {
            *df.entry(t.clone()).or_default() += 1;
        }
    }

    let k1 = 1.5;
    let b = 0.75;
    let mut scored: Vec<(usize, f64)> = sent_tokens
        .iter()
        .enumerate()
        .map(|(idx, toks)| {
            let dl = toks.len() as f64;
            let mut tf_map: HashMap<&str, usize> = HashMap::new();
            for t in toks {
                *tf_map.entry(t.as_str()).or_default() += 1;
            }
            let mut bm25 = 0.0;
            for qt in &q_terms {
                let tf = *tf_map.get(qt.as_str()).unwrap_or(&0) as f64;
                if tf > 0.0 {
                    let df_v = *df.get(qt).unwrap_or(&0) as f64;
                    let idf = ((n_docs - df_v + 0.5) / (df_v + 0.5) + 1.0).ln().max(0.1);
                    bm25 += idf * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avg_dl)));
                }
            }
            let sent_low = sentences[idx].to_lowercase();
            let phrase_boost = if clean_phrase.len() >= 5 && sent_low.contains(&clean_phrase) {
                3.2
            } else {
                0.0
            };
            let pos_boost = 0.25 * (1.0 - idx as f64 / n_docs);
            (idx, bm25 + phrase_boost + pos_boost)
        })
        .collect();

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut chosen: Vec<usize> = scored.into_iter().take(top_k).map(|(i, _)| i).collect();
    chosen.sort_unstable();
    chosen.into_iter().map(|i| sentences[i].clone()).collect()
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if matches!(ch, '.' | '!' | '?') && cur.len() > 25 {
            let trimmed = cur.trim().to_string();
            if !trimmed.is_empty() {
                out.push(trimmed);
            }
            cur.clear();
        }
    }
    let rem = cur.trim().to_string();
    if rem.split_whitespace().count() >= 5 {
        out.push(rem);
    }
    out
}

fn norm_tokens(s: &str) -> Vec<String> {
    let stops = ["the", "a", "an", "is", "are", "was", "were", "in", "on", "of", "to", "for", "and", "or", "with", "by", "as", "at", "that", "this", "it"];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !stops.contains(w))
        .map(|w| w.to_string())
        .collect()
}

fn cosine_sim(a: &HashMap<String, f64>, b: &HashMap<String, f64>) -> f64 {
    let mut dot = 0.0;
    let na: f64 = a.values().map(|v| v * v).sum::<f64>().sqrt();
    let nb: f64 = b.values().map(|v| v * v).sum::<f64>().sqrt();
    if na < 1e-12 || nb < 1e-12 {
        return 0.0;
    }
    for (k, va) in a {
        if let Some(vb) = b.get(k) {
            dot += va * vb;
        }
    }
    dot / (na * nb)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(val) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tracking_param_stripping() {
        let u = strip_tracking_params("https://example.com/post?id=42&utm_source=twitter&fbclid=xyz");
        assert_eq!(u, "https://example.com/post?id=42");
    }

    #[test]
    fn test_duckduckgo_html_parser() {
        let mock = r#"<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Frust-lang.org%2F%3Futm_source%3Dddg">Rust Language</a><a class="result__snippet">Fast reliable systems programming language.</a></div>"#;
        let hits = parse_duckduckgo_html(mock);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Rust Language");
        assert_eq!(hits[0].url, "https://rust-lang.org/");
        assert!(hits[0].snippet.contains("Fast reliable"));
    }

    #[test]
    fn test_textrank_summarizer() {
        let text = "Rust prevents memory safety bugs at compile time using ownership. Garbage collectors add runtime overhead in other languages. Ownership and borrowing ensure zero-cost memory safety without a GC. Weather tomorrow will be sunny across coastal regions.";
        let top = extractive_summarize_textrank(text, "rust memory safety", 2);
        assert_eq!(top.len(), 2);
        assert!(top.iter().any(|s| s.contains("Rust") || s.contains("Ownership")));
    }

    #[test]
    fn test_noisy_query_normalization_and_instant_json() {
        assert_eq!(normalize_search_query("nahhhhh"), "nah");
        assert_eq!(normalize_search_query("whattt is entropy pls"), "what is entropy");
        let rep = search_ephemeral("nahhhhh", None).unwrap();
        assert!(rep.summary.contains("casual remark"));

        let mock_ia = r#"{"Heading":"Entropy","AbstractText":"Entropy measures thermodynamic disorder.","AbstractURL":"https://en.wikipedia.org/wiki/Entropy?utm_source=ddg"}"#;
        let (h, u, a) = parse_ddg_instant_json(mock_ia).unwrap();
        assert_eq!(h, "Entropy");
        assert_eq!(u, "https://en.wikipedia.org/wiki/Entropy");
        assert!(a.contains("disorder"));
    }

    #[test]
    fn test_ddg_lite_antibot_bm25_and_domain_cards() {
        let lite_html = r#"<tr><td><a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdoc.rust-lang.org%2Fbook%2Fch04-00-understanding-ownership.html" class='result-link'>Understanding Ownership - The Rust Book</a></td></tr><tr><td class='result-snippet'>Ownership is Rust's most unique feature enabling memory safety guarantees without garbage collection.</td></tr>"#;
        let parsed = parse_duckduckgo_lite_html(lite_html);
        assert_eq!(parsed.len(), 1);
        assert_eq!(extract_domain(&parsed[0].url), "doc.rust-lang.org");
        assert!(format_source_card_line(&parsed[0]).starts_with("[doc.rust-lang.org]"));

        assert!(looks_like_antibot_page("Please verify you are human via g-recaptcha"));
        assert!(!looks_like_antibot_page("Ownership is Rust's core memory safety guarantee."));

        let corpus = "Garbage collection pauses execution unpredictably. Quantum tunneling describes wave propagation through barriers. Rust memory safety eliminates data races and dangling pointers using compile-time ownership checks. Random cooking recipe for pasta sauce.";
        let top = extractive_summarize_bm25(corpus, "rust memory safety", 1);
        assert_eq!(top.len(), 1);
        assert!(top[0].contains("Rust memory safety"), "got: {:?}", top);
        assert!(top[0].ends_with('.'));
    }
}
