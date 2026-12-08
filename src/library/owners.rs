// Who added each book, whether it is private, and how much room people use.
// Books with no owner belong to everyone (dropped in by hand, or from before accounts).

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Mutex, MutexGuard, OnceLock},
};

use serde::{Deserialize, Serialize};

use crate::accounts::{self, data_dir};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Owner {
    pub user: String,
    #[serde(default)]
    pub private: bool,
}

type Owners = HashMap<String, Owner>;

fn file() -> std::path::PathBuf {
    data_dir().join("owners.json")
}

fn all() -> MutexGuard<'static, Owners> {
    static ALL: OnceLock<Mutex<Owners>> = OnceLock::new();
    ALL.get_or_init(|| {
        Mutex::new(
            fs::read(file())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
        )
    })
    .lock()
    .unwrap_or_else(|p| p.into_inner())
}

fn save(map: &Owners) {
    let _ = fs::create_dir_all(data_dir());
    if let Ok(bytes) = serde_json::to_vec(map) {
        let tmp = file().with_extension("tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, file());
        }
    }
}

fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn record(path: &Path, user: &str) {
    let mut map = all();
    map.insert(key(path), Owner { user: user.to_string(), private: false });
    save(&map);
}

pub fn get(path: &Path) -> Option<Owner> {
    all().get(&key(path)).cloned()
}

pub fn set_private(path: &Path, private: bool) -> bool {
    let mut map = all();
    let Some(owner) = map.get_mut(&key(path)) else {
        return false;
    };
    owner.private = private;
    save(&map);
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    true
}

/// Can the current person see this book?
pub fn visible(path: &Path) -> bool {
    match all().get(&key(path)) {
        Some(owner) if owner.private => {
            accounts::current().is_some_and(|w| w.id == owner.user)
        }
        _ => true,
    }
}

/// Can the current person change or delete this book?
pub fn may_edit(path: &Path) -> bool {
    match accounts::current() {
        Some(w) if w.admin => true,
        Some(w) => all().get(&key(path)).is_some_and(|o| o.user == w.id),
        None => false,
    }
}

/// Bytes of library books a user added.
pub fn used_by(user: &str) -> u64 {
    all()
        .iter()
        .filter(|(_, o)| o.user == user)
        .filter_map(|(p, _)| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

/// Forget books that are gone from disk.
pub fn prune() {
    let mut map = all();
    let before = map.len();
    map.retain(|p, _| Path::new(p).exists());
    if map.len() != before {
        save(&map);
    }
}

/// Limit in bytes for the current person, if any. Admins have none.
pub fn quota() -> Option<u64> {
    let who = accounts::current()?;
    if who.admin {
        return None;
    }
    let book = accounts::lock();
    let user = book.users.iter().find(|u| u.id == who.id)?;
    let mb = user.quota_mb.unwrap_or(book.quota_mb);
    (mb > 0).then_some(mb * 1024 * 1024)
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Bumps whenever a book turns private or public, so syncs and caches notice.
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed) ^ super::lending::generation().rotate_left(16)
}

/// The books the current person may see. Cheap when nothing is private.
pub fn filter(books: &std::sync::Arc<Vec<super::models::Book>>) -> std::sync::Arc<Vec<super::models::Book>> {
    let map = all();
    let me = accounts::current().map(|w| w.id);
    let lent = super::lending::hidden_set();
    let hidden = |b: &super::models::Book| {
        map.get(&key(&b.path))
            .is_some_and(|o| o.private && me.as_deref() != Some(o.user.as_str()))
            || lent.contains(&b.id)
    };
    if !books.iter().any(hidden) {
        return std::sync::Arc::clone(books);
    }
    std::sync::Arc::new(books.iter().filter(|b| !hidden(b)).cloned().collect())
}
