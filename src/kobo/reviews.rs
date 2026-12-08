// Ratings and reviews for our own books, kept in one JSON file.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{info, warn};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Review {
    #[serde(default)]
    pub rating: Option<u8>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub date: String,
}

type Reviews = HashMap<String, Review>;

fn file() -> PathBuf {
    crate::accounts::data_file("reviews.json")
}

fn with<T>(work: impl FnOnce(&mut Reviews) -> T) -> T {
    static ALL: OnceLock<Mutex<HashMap<String, Reviews>>> = OnceLock::new();

    let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    let reviews = all.entry(crate::accounts::space_key()).or_insert_with(|| {
        fs::read(file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    });
    work(reviews)
}

fn update(id: &str, change: impl FnOnce(&mut Review)) {
    with(|reviews| {
    let review = reviews.entry(id.to_string()).or_default();
    change(review);
    review.date = now();

    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    match serde_json::to_vec_pretty(&*reviews) {
        Ok(bytes) => {
            let tmp = path.with_extension("tmp");
            if let Err(error) = fs::write(&tmp, bytes).and_then(|_| fs::rename(&tmp, &path)) {
                warn!("cannot save reviews: {error}");
            }
        }
        Err(error) => warn!("cannot save reviews: {error}"),
    }
    })
}

fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let (y, m, d) = civil(days as i64);
    let rem = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.0000000Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

// Days since 1970-01-01 to a calendar date.
pub(crate) fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

pub fn get(id: &str) -> Option<Review> {
    with(|reviews| reviews.get(id).cloned())
}

pub fn rate(id: &str, rating: u8) {
    update(id, |review| review.rating = Some(rating.clamp(1, 5)));
}

// From the web page.
pub fn set(id: &str, rating: Option<u8>, title: String, body: String) {
    update(id, |review| {
        review.rating = rating.filter(|&n| n > 0).map(|n| n.clamp(1, 5));
        review.title = title.trim().to_string();
        review.body = body.trim().to_string();
    });
}

// Kobo's request body was never recorded, so take the usual field names.
pub fn save(id: &str, body: &[u8]) {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    info!("review body for {id}: {}", String::from_utf8_lossy(body));

    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| value.get(*key).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string()
    };
    let title = text(&["Title", "title"]);
    let body = text(&["Body", "body", "Text", "ReviewText", "Review"]);
    let rating = ["Rating", "rating"]
        .iter()
        .find_map(|key| value.get(*key).and_then(Value::as_u64))
        .map(|n| n as u8);

    update(id, |review| {
        review.title = title;
        review.body = body;
        if rating.is_some() {
            review.rating = rating.map(|n| n.clamp(1, 5));
        }
    });
}

fn item(id: &str, review: &Review) -> Value {
    json!({
        "Id": format!("Book-{id}-kopen"),
        "RevisionId": id,
        "ProductId": id,
        "CrossRevisionId": id,
        "PublicationId": "00000000-0000-0000-0000-000000000000",
        "Title": review.title,
        "Body": review.body,
        "AuthorDisplayName": "Me",
        "Rating": review.rating.unwrap_or(0),
        "CreationDate": review.date,
        "Likes": 0,
        "Dislikes": 0,
        "ModerationStatus": "Approved",
    })
}

fn written(review: &Review) -> bool {
    !review.title.is_empty() || !review.body.is_empty()
}

// GET /products/{id}/reviews
pub fn for_book(id: &str) -> Value {
    let review = get(id);
    let items: Vec<Value> = review
        .iter()
        .filter(|review| written(review))
        .map(|review| item(id, review))
        .collect();

    let mut summary = json!({});
    if let Some(rating) = review.as_ref().and_then(|r| r.rating) {
        let mut histogram = json!({ "1": 0, "2": 0, "3": 0, "4": 0, "5": 0 });
        histogram[rating.to_string()] = json!(1);
        summary[id] = json!({
            "AvgRating": rating as f64,
            "OpinionCount": 1,
            "RatingHistogram": histogram,
            "NumberOfReviews": items.len(),
        });
    }

    json!({
        "ReviewSummary": summary,
        "Items": items,
        "TotalPageCount": if items.is_empty() { 0 } else { 1 },
        "CurrentPageIndex": if items.is_empty() { 0 } else { 1 },
    })
}

// GET /user/reviews?ProductIds=a,b
pub fn mine(ids: &[&str]) -> Value {
    let items: Vec<Value> = ids
        .iter()
        .filter_map(|id| get(id).filter(written).map(|review| item(id, &review)))
        .collect();

    json!({
        "Items": items,
        "TotalPageCount": if items.is_empty() { 0 } else { 1 },
        "CurrentPageIndex": 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_428), (2025, 12, 6));
    }
}
