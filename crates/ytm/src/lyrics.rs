//! Time-synced lyrics from LRCLIB (https://lrclib.net), the source the old app's
//! "synced lyrics" mod used as well.

use std::sync::Arc;

use anyhow::{Result, bail};
use futures::AsyncReadExt as _;
use gpui_kit::http_client::{AsyncBody, HttpClient, HttpRequestExt as _, Method, RedirectPolicy, Request, Url};
use serde::Deserialize;

use crate::api::Track;

#[derive(Clone, Debug, PartialEq)]
pub struct SyncedLine {
    /// Seconds into the song.
    pub at: f64,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibEntry {
    duration: Option<f64>,
    synced_lyrics: Option<String>,
}

/// Parses `[mm:ss.xx] text` lines; lines with several time tags appear several times.
pub fn parse_lrc(lrc: &str) -> Vec<SyncedLine> {
    let mut lines = Vec::new();
    for raw in lrc.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(tag) = rest.strip_prefix('[') {
            let Some(end) = tag.find(']') else { break };
            let (stamp, after) = (&tag[..end], &tag[end + 1..]);
            match parse_stamp(stamp) {
                Some(at) => times.push(at),
                // Metadata such as [ar:Artist]: not a lyric line.
                None => {
                    times.clear();
                    rest = "";
                    break;
                }
            }
            rest = after;
        }
        let text = rest.trim().to_string();
        for at in times {
            lines.push(SyncedLine { at, text: text.clone() });
        }
    }
    lines.sort_by(|a, b| a.at.total_cmp(&b.at));
    lines
}

fn parse_stamp(stamp: &str) -> Option<f64> {
    let (minutes, seconds) = stamp.split_once(':')?;
    let minutes: f64 = minutes.trim().parse().ok()?;
    let seconds: f64 = seconds.trim().replace(',', ".").parse().ok()?;
    Some(minutes * 60. + seconds)
}

/// The line being sung at `time`.
pub fn current_line(lines: &[SyncedLine], time: f64) -> Option<usize> {
    let index = lines.partition_point(|line| line.at <= time + 0.15);
    index.checked_sub(1)
}

/// "Get Lucky (feat. Pharrell Williams) [Radio Edit]" -> "Get Lucky"
fn plain_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split(" - ").next().unwrap_or("").trim().to_string()
}

/// Seconds from "3:47" or "1:02:05".
pub fn parse_duration(text: &str) -> Option<f64> {
    text.split(':').try_fold(0., |total, part| part.trim().parse::<f64>().ok().map(|n| total * 60. + n))
}

async fn get_json(client: &Arc<dyn HttpClient>, url: Url) -> Result<Option<Vec<u8>>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url.as_str())
        .header("Accept", "application/json")
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::empty())?;
    let mut response = client.send(request).await?;
    let status = response.status();
    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    if status.as_u16() == 404 {
        return Ok(None);
    }
    if !status.is_success() {
        bail!("LRCLIB answered {status}");
    }
    Ok(Some(body))
}

/// Looks the song up: first an exact match, then a search that tolerates other spellings.
pub async fn fetch(client: Arc<dyn HttpClient>, track: Track, duration: f64) -> Result<Option<Vec<SyncedLine>>> {
    let artist = track.artists.split(", ").next().unwrap_or_default().to_string();
    let title = plain_title(&track.title);
    let duration = (duration > 0.).then_some(duration).or_else(|| track.duration.as_deref().and_then(parse_duration));

    let mut params = vec![("artist_name", artist.clone()), ("track_name", title.clone())];
    if let Some(album) = &track.album {
        params.push(("album_name", album.clone()));
    }
    if let Some(duration) = duration {
        params.push(("duration", format!("{}", duration.round())));
    }
    let exact = Url::parse_with_params("https://lrclib.net/api/get", &params)?;
    if let Some(body) = get_json(&client, exact).await? {
        if let Ok(entry) = serde_json::from_slice::<LrclibEntry>(&body) {
            if let Some(lrc) = entry.synced_lyrics.filter(|l| !l.trim().is_empty()) {
                return Ok(Some(parse_lrc(&lrc)));
            }
        }
    }

    let search = Url::parse_with_params("https://lrclib.net/api/search", &[("track_name", title), ("artist_name", artist)])?;
    let Some(body) = get_json(&client, search).await? else { return Ok(None) };
    let entries: Vec<LrclibEntry> = serde_json::from_slice(&body).unwrap_or_default();
    let fits = |entry: &LrclibEntry| match (entry.duration, duration) {
        (Some(a), Some(b)) => (a - b).abs() <= 4.,
        _ => true,
    };
    Ok(entries
        .into_iter()
        .filter(|entry| fits(entry))
        .find_map(|entry| entry.synced_lyrics.filter(|l| !l.trim().is_empty()))
        .map(|lrc| parse_lrc(&lrc)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_lines() {
        let lines = parse_lrc("[ar:Daft Punk]\n[00:01.50]Like the legend of the phoenix\n[00:05.00][01:10.25]Hold on\n[00:09.00]");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], SyncedLine { at: 1.5, text: "Like the legend of the phoenix".into() });
        assert_eq!(lines[1].text, "Hold on");
        assert_eq!(lines[3].at, 70.25);
        assert_eq!(current_line(&lines, 0.5), None);
        assert_eq!(current_line(&lines, 6.0), Some(1));
    }

    #[test]
    fn titles_and_durations() {
        assert_eq!(plain_title("Get Lucky (feat. Pharrell Williams) [Radio Edit]"), "Get Lucky");
        assert_eq!(plain_title("One More Time - Radio Edit"), "One More Time");
        assert_eq!(parse_duration("6:10"), Some(370.));
        assert_eq!(parse_duration("1:02:05"), Some(3725.));
    }
}
