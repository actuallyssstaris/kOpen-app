// openDrive: library lending.
//
// A library is either run on this server ("kopen": its books are lent from
// copies held here) or lives elsewhere ("overdrive", "opds", "web"): for those
// kOpen keeps the card and links out, and files arrive exactly as the library
// issues them. Nothing here touches DRM.
//
// A book with copies in a kOpen library stays out of everyone's shelf except
// people who hold a loan on it. Loans end on their due date; the next hold in
// line then gets the copy.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::models::LibraryState;
use crate::accounts::{self, data_dir, events};

const DAY: u64 = 24 * 60 * 60;

fn short_id() -> String {
    accounts::random_hex(1)[..12].to_string()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Library {
    pub id: String,
    pub name: String,
    /// kopen, overdrive, opds or web.
    pub kind: String,
    #[serde(default)]
    pub url: String,
    pub loan_days: u64,
    pub max_loans: usize,
    pub max_holds: usize,
    /// OverDrive library id, for the catalog API when partner keys are set.
    #[serde(default)]
    pub overdrive_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub user: String,
    pub library: String,
    /// What the person calls it, or the last digits of the card. Never a PIN.
    #[serde(default)]
    pub label: String,
    pub added: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Loan {
    pub id: String,
    pub user: String,
    pub card: String,
    pub book: String,
    pub start: u64,
    pub due: u64,
    #[serde(default)]
    pub renewals: u32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Hold {
    pub id: String,
    pub user: String,
    pub card: String,
    pub book: String,
    pub placed: u64,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub libraries: Vec<Library>,
    #[serde(default)]
    pub cards: Vec<Card>,
    /// book id -> library id -> copies
    #[serde(default)]
    pub copies: HashMap<String, HashMap<String, usize>>,
    #[serde(default)]
    pub loans: Vec<Loan>,
    #[serde(default)]
    pub holds: Vec<Hold>,
}

impl Store {
    fn library(&self, id: &str) -> Option<&Library> {
        self.libraries.iter().find(|l| l.id == id)
    }

    fn card_library(&self, card: &str) -> Option<&Library> {
        let card = self.cards.iter().find(|c| c.id == card)?;
        self.library(&card.library)
    }

    fn copies_in(&self, book: &str, library: &str) -> usize {
        self.copies.get(book).and_then(|m| m.get(library)).copied().unwrap_or(0)
    }

    fn out_in(&self, book: &str, library: &str) -> usize {
        self.loans
            .iter()
            .filter(|l| l.book == book && self.card_library(&l.card).is_some_and(|x| x.id == library))
            .count()
    }

    fn available(&self, book: &str, library: &str) -> usize {
        self.copies_in(book, library).saturating_sub(self.out_in(book, library))
    }

    fn queue(&self, book: &str, library: &str) -> Vec<&Hold> {
        let mut q: Vec<_> = self
            .holds
            .iter()
            .filter(|h| h.book == book && self.card_library(&h.card).is_some_and(|x| x.id == library))
            .collect();
        q.sort_by_key(|h| h.placed);
        q
    }

    /// End overdue loans and hand freed copies to the next hold.
    fn sweep(&mut self, now: u64) -> bool {
        let before = self.loans.len();
        let ended: Vec<Loan> = self.loans.iter().filter(|l| l.due <= now).cloned().collect();
        self.loans.retain(|l| l.due > now);
        for loan in &ended {
            events::notify(&loan.user, &format!("A loan ended: {}.", title_of(&loan.book)));
        }
        let mut changed = before != self.loans.len();
        changed |= self.fill_holds(now);
        changed
    }

    fn fill_holds(&mut self, now: u64) -> bool {
        let mut changed = false;
        loop {
            let next = self.holds.iter().enumerate().filter_map(|(i, h)| {
                let lib = self.card_library(&h.card)?;
                (self.available(&h.book, &lib.id) > 0
                    && self.queue(&h.book, &lib.id).first().is_some_and(|f| f.id == h.id))
                .then_some((i, lib.loan_days))
            }).next();
            let Some((at, days)) = next else { break };
            let hold = self.holds.remove(at);
            events::notify(&hold.user, &format!("Your hold is ready and on loan now: {}.", title_of(&hold.book)));
            self.loans.push(Loan {
                id: short_id(),
                user: hold.user,
                card: hold.card,
                book: hold.book,
                start: now,
                due: now + days * DAY,
                renewals: 0,
            });
            changed = true;
        }
        changed
    }
}

/// A library by id.
pub fn library(id: &str) -> Option<Library> {
    store().library(id).cloned()
}

fn file() -> PathBuf {
    data_dir().join("lending.json")
}

fn store() -> MutexGuard<'static, Store> {
    static ALL: OnceLock<Mutex<Store>> = OnceLock::new();
    let mut guard = ALL
        .get_or_init(|| {
            Mutex::new(
                fs::read(file())
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default(),
            )
        })
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if guard.sweep(accounts::now()) {
        save(&guard);
    }
    guard
}

fn save(store: &Store) {
    let _ = fs::create_dir_all(data_dir());
    if let Ok(bytes) = serde_json::to_vec_pretty(store) {
        let tmp = file().with_extension("tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, file());
        }
    }
    bump();
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn bump() {
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Changes whenever a loan starts or ends, so syncs notice.
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

static TITLES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn titles() -> MutexGuard<'static, HashMap<String, String>> {
    TITLES.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner())
}

fn title_of(book: &str) -> String {
    titles().get(book).cloned().unwrap_or_else(|| "a book".into())
}

/// Is this book held for lending, and not on loan to the current person?
/// Admins always see lending stock.
pub fn hidden(book: &uuid::Uuid) -> bool {
    let id = book.to_string();
    let who = accounts::current();
    if who.as_ref().is_some_and(|w| w.admin) {
        return false;
    }
    let s = store();
    if !s.copies.get(&id).is_some_and(|m| m.values().any(|&n| n > 0)) {
        return false;
    }
    !who.is_some_and(|w| s.loans.iter().any(|l| l.book == id && l.user == w.id))
}

/// Every lent book the current person cannot see right now. One lock for a
/// whole shelf instead of one per book.
pub fn hidden_set() -> std::collections::HashSet<uuid::Uuid> {
    let who = accounts::current();
    if who.as_ref().is_some_and(|w| w.admin) {
        return Default::default();
    }
    let s = store();
    let me = who.map(|w| w.id);
    s.copies
        .iter()
        .filter(|(_, m)| m.values().any(|&n| n > 0))
        .filter(|(id, _)| !s.loans.iter().any(|l| &l.book == *id && Some(&l.user) == me.as_ref()))
        .filter_map(|(id, _)| id.parse().ok())
        .collect()
}

/// Runs every few minutes so loans end on time even when nobody is looking.
pub fn spawn_sweeper() {
    tokio::spawn(async {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(300));
        loop {
            tick.tick().await;
            drop(store());
        }
    });
}

type Lib = Arc<Mutex<LibraryState>>;

pub fn router() -> Router<Lib> {
    Router::new()
        .route("/api/lending", get(overview))
        .route("/api/lending/libraries", post(add_library))
        .route("/api/lending/libraries/{id}", delete(remove_library).put(edit_library))
        .route("/api/lending/cards", post(add_card))
        .route("/api/lending/cards/{id}", delete(remove_card))
        .route("/api/lending/copies", post(set_copies))
        .route("/api/lending/catalog", get(catalog))
        .route("/api/lending/borrow", post(borrow))
        .route("/api/lending/loans/{id}/renew", post(renew))
        .route("/api/lending/loans/{id}/return", post(give_back))
        .route("/api/lending/holds/{id}", delete(cancel_hold))
        .route("/api/lending/staff", get(staff))
}

fn me() -> Result<accounts::Who, Response> {
    accounts::current().ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())
}

fn admin() -> Result<accounts::Who, Response> {
    match accounts::current() {
        Some(w) if w.admin => Ok(w),
        Some(_) => Err(StatusCode::FORBIDDEN.into_response()),
        None => Err(StatusCode::UNAUTHORIZED.into_response()),
    }
}

fn bad(text: &str) -> Response {
    (StatusCode::BAD_REQUEST, text.to_string()).into_response()
}

fn remember_titles(library: &Lib) {
    let state = library.lock().unwrap_or_else(|p| p.into_inner());
    let mut t = titles();
    for b in state.books.iter() {
        t.insert(b.id.to_string(), b.title.clone());
    }
}

fn book_json(library: &Lib, id: &str) -> serde_json::Value {
    let state = library.lock().unwrap_or_else(|p| p.into_inner());
    let book = id.parse::<uuid::Uuid>().ok().and_then(|u| state.books.iter().find(|b| b.id == u));
    match book {
        Some(b) => json!({ "id": id, "title": b.title, "author": b.author }),
        None => json!({ "id": id, "title": "Removed book", "author": "" }),
    }
}

fn library_json(l: &Library) -> serde_json::Value {
    json!({
        "id": l.id, "name": l.name, "kind": l.kind, "url": l.url,
        "overdrive_id": l.overdrive_id,
        "loan_days": l.loan_days, "max_loans": l.max_loans, "max_holds": l.max_holds,
    })
}

async fn overview(State(library): State<Lib>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    remember_titles(&library);
    let s = store();
    let cards: Vec<_> = s.cards.iter().filter(|c| c.user == me.id).map(|c| {
        let lib = s.library(&c.library);
        json!({
            "id": c.id, "label": c.label, "library": c.library,
            "name": lib.map(|l| l.name.clone()).unwrap_or_default(),
            "kind": lib.map(|l| l.kind.clone()).unwrap_or_default(),
            "url": lib.map(|l| l.url.clone()).unwrap_or_default(),
        })
    }).collect();
    let loans: Vec<_> = s.loans.iter().filter(|l| l.user == me.id).map(|l| {
        let lib = s.card_library(&l.card);
        let waiting = lib.map(|x| s.queue(&l.book, &x.id).len()).unwrap_or(0);
        json!({
            "id": l.id, "book": book_json(&library, &l.book), "start": l.start, "due": l.due,
            "library": lib.map(|x| x.name.clone()).unwrap_or_default(),
            "renewable": waiting == 0 && l.renewals < 2,
        })
    }).collect();
    let holds: Vec<_> = s.holds.iter().filter(|h| h.user == me.id).map(|h| {
        let lib = s.card_library(&h.card);
        let place = lib
            .map(|x| s.queue(&h.book, &x.id).iter().position(|q| q.id == h.id).unwrap_or(0) + 1)
            .unwrap_or(0);
        json!({
            "id": h.id, "book": book_json(&library, &h.book), "placed": h.placed, "place": place,
            "library": lib.map(|x| x.name.clone()).unwrap_or_default(),
        })
    }).collect();
    Json(json!({
        "libraries": s.libraries.iter().map(library_json).collect::<Vec<_>>(),
        "cards": cards, "loans": loans, "holds": holds, "admin": me.admin,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct LibraryForm {
    name: String,
    kind: String,
    #[serde(default)]
    url: String,
    loan_days: Option<u64>,
    max_loans: Option<usize>,
    max_holds: Option<usize>,
    overdrive_id: Option<String>,
}

fn check_library(form: LibraryForm, id: String) -> Result<Library, Response> {
    let name: String = form.name.trim().chars().take(120).collect();
    if name.is_empty() {
        return Err(bad("Give the library a name."));
    }
    if !["kopen", "overdrive", "opds", "web", "archive"].contains(&form.kind.as_str()) {
        return Err(bad("Unknown kind of library."));
    }
    let url = if form.kind == "archive" && form.url.trim().is_empty() { "https://archive.org".to_string() } else { form.url.trim().to_string() };
    if form.kind != "kopen" && !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(bad("Give the library's web address."));
    }
    Ok(Library {
        id,
        name,
        kind: form.kind,
        url: url.chars().take(500).collect(),
        loan_days: form.loan_days.unwrap_or(21).clamp(1, 120),
        max_loans: form.max_loans.unwrap_or(5).clamp(1, 100),
        max_holds: form.max_holds.unwrap_or(5).clamp(0, 100),
        overdrive_id: form.overdrive_id.map(|s| s.trim().chars().take(40).collect()).filter(|s: &String| !s.is_empty()),
    })
}

async fn add_library(Json(form): Json<LibraryForm>) -> Response {
    if let Err(r) = admin() { return r }
    let lib = match check_library(form, short_id()) { Ok(l) => l, Err(r) => return r };
    events::audit("library added", &lib.name);
    let mut s = store();
    let out = library_json(&lib);
    s.libraries.push(lib);
    save(&s);
    Json(out).into_response()
}

async fn edit_library(Path(id): Path<String>, Json(form): Json<LibraryForm>) -> Response {
    if let Err(r) = admin() { return r }
    let lib = match check_library(form, id.clone()) { Ok(l) => l, Err(r) => return r };
    let mut s = store();
    let Some(slot) = s.libraries.iter_mut().find(|l| l.id == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    *slot = lib;
    save(&s);
    StatusCode::NO_CONTENT.into_response()
}

async fn remove_library(Path(id): Path<String>) -> Response {
    if let Err(r) = admin() { return r }
    let mut s = store();
    let Some(at) = s.libraries.iter().position(|l| l.id == id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let gone = s.libraries.remove(at);
    let cards: Vec<String> = s.cards.iter().filter(|c| c.library == id).map(|c| c.id.clone()).collect();
    s.cards.retain(|c| c.library != id);
    s.loans.retain(|l| !cards.contains(&l.card));
    s.holds.retain(|h| !cards.contains(&h.card));
    for m in s.copies.values_mut() {
        m.remove(&id);
    }
    s.copies.retain(|_, m| !m.is_empty());
    save(&s);
    events::audit("library removed", &gone.name);
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct CardForm {
    library: String,
    #[serde(default)]
    label: String,
}

async fn add_card(Json(form): Json<CardForm>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    let mut s = store();
    if s.library(&form.library).is_none() {
        return bad("No such library.");
    }
    if s.cards.iter().filter(|c| c.user == me.id).count() >= 20 {
        return bad("That is a lot of cards. Remove one first.");
    }
    let card = Card {
        id: short_id(),
        user: me.id,
        library: form.library,
        label: form.label.trim().chars().take(60).collect(),
        added: accounts::now(),
    };
    let id = card.id.clone();
    s.cards.push(card);
    save(&s);
    Json(json!({ "id": id })).into_response()
}

async fn remove_card(Path(id): Path<String>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    let mut s = store();
    if !s.cards.iter().any(|c| c.id == id && c.user == me.id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if s.loans.iter().any(|l| l.card == id) {
        return bad("Return this card's loans first.");
    }
    s.cards.retain(|c| c.id != id);
    s.holds.retain(|h| h.card != id);
    save(&s);
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct CopiesForm {
    book: String,
    library: String,
    copies: usize,
}

/// Put a book from this server into a kOpen library, or take it out (0 copies).
async fn set_copies(State(library): State<Lib>, Json(form): Json<CopiesForm>) -> Response {
    if let Err(r) = admin() { return r }
    let exists = {
        let state = library.lock().unwrap_or_else(|p| p.into_inner());
        state.find_book_by_id(&form.book).map(|b| b.drm)
    };
    match exists {
        None => return StatusCode::NOT_FOUND.into_response(),
        Some(true) => return bad("Only DRM-free books can be lent from here."),
        Some(false) => {}
    }
    remember_titles(&library);
    let mut s = store();
    if !s.library(&form.library).is_some_and(|l| l.kind == "kopen") {
        return bad("Copies only go into a library run on this server.");
    }
    let n = form.copies.min(1000);
    let entry = s.copies.entry(form.book.clone()).or_default();
    if n == 0 {
        entry.remove(&form.library);
    } else {
        entry.insert(form.library.clone(), n);
    }
    s.copies.retain(|_, m| !m.is_empty());
    s.fill_holds(accounts::now());
    save(&s);
    events::audit("lending copies", &format!("{} x{n}", title_of(&form.book)));
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
struct CatalogQuery {
    library: String,
}

async fn catalog(State(library): State<Lib>, Query(q): Query<CatalogQuery>) -> Response {
    if let Err(r) = me() { return r }
    let s = store();
    if s.library(&q.library).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut out: Vec<_> = s
        .copies
        .iter()
        .filter_map(|(book, m)| {
            let copies = *m.get(&q.library)?;
            let mut b = book_json(&library, book);
            b["copies"] = json!(copies);
            b["available"] = json!(s.available(book, &q.library));
            b["waiting"] = json!(s.queue(book, &q.library).len());
            Some(b)
        })
        .collect();
    out.sort_by(|a, b| a["title"].as_str().cmp(&b["title"].as_str()));
    Json(out).into_response()
}

#[derive(Deserialize)]
struct BorrowForm {
    book: String,
    card: String,
}

/// Borrow if a copy is free, otherwise join the hold queue.
async fn borrow(State(library): State<Lib>, Json(form): Json<BorrowForm>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    remember_titles(&library);
    let mut s = store();
    if !s.cards.iter().any(|c| c.id == form.card && c.user == me.id) {
        return bad("That card is not yours.");
    }
    let Some(lib) = s.card_library(&form.card).cloned() else {
        return bad("That card's library is gone.");
    };
    if s.copies_in(&form.book, &lib.id) == 0 {
        return bad("This library does not lend that book.");
    }
    let mine = |user: &str, card: &str| s.cards.iter().any(|c| c.id == card && c.user == user
        && s.card_library(card).is_some_and(|x| x.id == lib.id));
    if s.loans.iter().any(|l| l.book == form.book && l.user == me.id) {
        return bad("You already have it.");
    }
    if s.holds.iter().any(|h| h.book == form.book && h.user == me.id) {
        return bad("You are already in line for it.");
    }
    let now = accounts::now();
    if s.available(&form.book, &lib.id) > 0 && s.queue(&form.book, &lib.id).is_empty() {
        if s.loans.iter().filter(|l| mine(&l.user, &l.card) && l.user == me.id).count() >= lib.max_loans {
            return bad(&format!("{} allows {} loans at a time.", lib.name, lib.max_loans));
        }
        let loan = Loan {
            id: short_id(),
            user: me.id.clone(),
            card: form.card,
            book: form.book.clone(),
            start: now,
            due: now + lib.loan_days * DAY,
            renewals: 0,
        };
        let due = loan.due;
        s.loans.push(loan);
        save(&s);
        events::audit("borrowed", &title_of(&form.book));
        return Json(json!({ "status": "loan", "due": due })).into_response();
    }
    if s.holds.iter().filter(|h| mine(&h.user, &h.card) && h.user == me.id).count() >= lib.max_holds {
        return bad(&format!("{} allows {} holds at a time.", lib.name, lib.max_holds));
    }
    s.holds.push(Hold {
        id: short_id(),
        user: me.id,
        card: form.card,
        book: form.book.clone(),
        placed: now,
    });
    let place = s.queue(&form.book, &lib.id).len();
    save(&s);
    Json(json!({ "status": "hold", "place": place })).into_response()
}

async fn renew(Path(id): Path<String>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    let mut s = store();
    let Some(loan) = s.loans.iter().find(|l| l.id == id && l.user == me.id).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(lib) = s.card_library(&loan.card).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !s.queue(&loan.book, &lib.id).is_empty() {
        return bad("Someone is waiting for it.");
    }
    if loan.renewals >= 2 {
        return bad("Already renewed twice.");
    }
    let due = accounts::now().max(loan.due) + lib.loan_days * DAY;
    if let Some(l) = s.loans.iter_mut().find(|l| l.id == id) {
        l.due = due;
        l.renewals += 1;
    }
    save(&s);
    Json(json!({ "due": due })).into_response()
}

async fn give_back(Path(id): Path<String>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    let mut s = store();
    let before = s.loans.len();
    s.loans.retain(|l| !(l.id == id && (l.user == me.id || me.admin)));
    if s.loans.len() == before {
        return StatusCode::NOT_FOUND.into_response();
    }
    s.fill_holds(accounts::now());
    save(&s);
    StatusCode::NO_CONTENT.into_response()
}

async fn cancel_hold(Path(id): Path<String>) -> Response {
    let me = match me() { Ok(w) => w, Err(r) => return r };
    let mut s = store();
    let before = s.holds.len();
    s.holds.retain(|h| !(h.id == id && (h.user == me.id || me.admin)));
    if s.holds.len() == before {
        return StatusCode::NOT_FOUND.into_response();
    }
    save(&s);
    StatusCode::NO_CONTENT.into_response()
}

/// Everything out and everyone waiting, for staff.
async fn staff(State(library): State<Lib>) -> Response {
    if let Err(r) = admin() { return r }
    let s = store();
    let name = |id: &str| accounts::find(id).map(|u| u.username).unwrap_or_default();
    let loans: Vec<_> = s.loans.iter().map(|l| json!({
        "id": l.id, "user": name(&l.user), "book": book_json(&library, &l.book), "due": l.due,
        "library": s.card_library(&l.card).map(|x| x.name.clone()).unwrap_or_default(),
    })).collect();
    let holds: Vec<_> = s.holds.iter().map(|h| json!({
        "id": h.id, "user": name(&h.user), "book": book_json(&library, &h.book), "placed": h.placed,
        "library": s.card_library(&h.card).map(|x| x.name.clone()).unwrap_or_default(),
    })).collect();
    let stock: Vec<_> = s.copies.iter().flat_map(|(book, m)| m.iter().map(move |(lib, n)| (book, lib, *n)))
        .map(|(book, lib, n)| json!({
            "book": book_json(&library, book), "copies": n, "available": s.available(book, lib),
            "library": s.library(lib).map(|x| x.name.clone()).unwrap_or_default(), "library_id": lib,
        })).collect();
    Json(json!({ "loans": loans, "holds": holds, "stock": stock })).into_response()
}

/// A person's lending record, for the data export.
pub fn of(user: &str) -> serde_json::Value {
    let s = store();
    json!({
        "cards": s.cards.iter().filter(|c| c.user == user).map(|c| json!({
            "library": s.library(&c.library).map(|l| l.name.clone()), "label": c.label,
        })).collect::<Vec<_>>(),
        "loans": s.loans.iter().filter(|l| l.user == user).map(|l| json!({
            "book": title_of(&l.book), "start": l.start, "due": l.due,
        })).collect::<Vec<_>>(),
        "holds": s.holds.iter().filter(|h| h.user == user).map(|h| json!({
            "book": title_of(&h.book), "placed": h.placed,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> Library {
        Library { id: "L".into(), name: "Town".into(), kind: "kopen".into(), url: String::new(),
            loan_days: 14, max_loans: 3, max_holds: 3, overdrive_id: None }
    }

    #[test]
    fn hold_gets_copy_when_loan_ends() {
        let mut s = Store { libraries: vec![lib()], ..Default::default() };
        for (c, u) in [("c1", "u1"), ("c2", "u2")] {
            s.cards.push(Card { id: c.into(), user: u.into(), library: "L".into(), label: String::new(), added: 0 });
        }
        s.copies.entry("b".into()).or_default().insert("L".into(), 1);
        s.loans.push(Loan { id: "x".into(), user: "u1".into(), card: "c1".into(), book: "b".into(),
            start: 0, due: 100, renewals: 0 });
        s.holds.push(Hold { id: "h".into(), user: "u2".into(), card: "c2".into(), book: "b".into(), placed: 5 });
        assert_eq!(s.available("b", "L"), 0);
        assert!(!s.sweep(50));
        assert!(s.sweep(100));
        assert_eq!(s.loans.len(), 1);
        assert_eq!(s.loans[0].user, "u2");
        assert_eq!(s.loans[0].due, 100 + 14 * DAY);
        assert!(s.holds.is_empty());
    }
}
