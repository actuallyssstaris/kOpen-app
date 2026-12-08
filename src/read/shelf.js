for (const k of ['offline', 'progress']) { const old = localStorage.getItem('kobink:' + k); if (old !== null) { if (localStorage.getItem('kopen:' + k) === null) localStorage.setItem('kopen:' + k, old); localStorage.removeItem('kobink:' + k); } }
let offline = {};

try {
  offline = JSON.parse(localStorage.getItem('kopen:offline')) || {};
} catch {}

function bindImages(root) {
  root.querySelectorAll('.book img').forEach((image) => {
    if (image.dataset.bound) return;
    image.dataset.bound = '1';
    const drop = () => image.remove();

    if (image.isConnected && image.complete && image.naturalWidth === 0 && image.currentSrc) {
      drop();
      return;
    }

    image.addEventListener('error', drop, { once: true });
  });
}

function hydrateBooks(root) {
  root.querySelectorAll('.book:not(.stack)').forEach((book) => {
    const id =
      book.dataset.book ||
      (book.querySelector('a')?.getAttribute('href') || '').split('/').pop();

    if (offline[id] && !book.querySelector('.offline-mark')) {
      const mark = document.createElement('span');
      mark.className = 'offline-mark';
      mark.textContent = 'Offline';
      book.querySelector('.cover')?.append(mark);
    }
  });
  bindImages(root);
}

hydrateBooks(document);

let armed = null;
let disarmTimer = null;

function disarm() {
  clearTimeout(disarmTimer);
  disarmTimer = null;
  if (!armed) return;
  delete armed.dataset.confirm;
  if (armed.dataset.label) {
    armed.setAttribute('aria-label', armed.dataset.label);
    armed.title = armed.dataset.label;
  }
  armed = null;
}

document.addEventListener('click', (event) => {
  if (armed && !event.target.closest('.cover-action')) disarm();
});

document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') disarm();
});

document.addEventListener('click', (event) => {
  const button = event.target.closest('.cover-action');
  if (!button || button.disabled) return;

  event.preventDefault();
  event.stopPropagation();

  const book = button.closest('.book');
  const id = book?.dataset.book;
  if (!id) return;

  const action = button.dataset.action;
  if (action === 'unread' && button.dataset.confirm !== 'true') {
    disarm();
    button.dataset.label = button.dataset.label || button.getAttribute('aria-label') || 'Mark as unread';
    button.dataset.confirm = 'true';
    button.setAttribute('aria-label', 'Tap again to mark unread');
    button.title = 'Tap again to mark unread';
    armed = button;
    disarmTimer = setTimeout(disarm, 3000);
    return;
  }

  disarm();
  const body =
    action === 'read'
      ? { percent: 100, chapter: '', chapter_percent: 100, page: 0, status: 'Finished' }
      : { percent: 0, chapter: '', chapter_percent: 0, page: 0, status: 'ReadyToRead' };

  const controls = book.querySelectorAll('.cover-action');
  controls.forEach((control) => {
    control.disabled = true;
  });

  fetch(`/read/${id}/progress`, {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  })
    .then((response) => {
      if (!response.ok) throw new Error(String(response.status));

      try {
        const pending = JSON.parse(localStorage.getItem('kopen:progress')) || {};
        if (pending[id]) {
          delete pending[id];
          localStorage.setItem('kopen:progress', JSON.stringify(pending));
        }
      } catch {}

      window.location.reload();
    })
    .catch(() => {
      controls.forEach((control) => {
        control.disabled = false;
      });
    });
});

const stackDialog = document.getElementById('stack-dialog');
const stackDialogTitle = document.getElementById('stack-dialog-title');
const stackDialogSub = document.getElementById('stack-dialog-sub');
const stackDialogGrid = document.getElementById('stack-dialog-grid');
const stackDialogClose = document.getElementById('stack-dialog-close');
let lastStackTrigger = null;

if (stackDialog && stackDialogGrid) {
  const openStack = (card, trigger) => {
    const tpl = card.querySelector('template.stack-books');
    if (!tpl) return;

    const series = card.dataset.stack || '';
    const count = Number(card.dataset.count || 0);
    const done = Number(card.dataset.done || 0);
    const author = card.querySelector('.by')?.textContent?.trim() || '';

    const parts = [];
    if (author) parts.push(author);
    if (done > 0 && done === count) parts.push(`${count} vols · Finished`);
    else if (done > 0) parts.push(`${done}/${count} read`);
    else parts.push(`${count} vols`);

    if (stackDialogTitle) stackDialogTitle.textContent = series;
    if (stackDialogSub) stackDialogSub.textContent = parts.join(' · ');
    stackDialogGrid.replaceChildren(tpl.content.cloneNode(true));
    hydrateBooks(stackDialogGrid);

    lastStackTrigger = trigger || null;
    stackDialog.showModal();
    stackDialogGrid.parentElement?.scrollTo(0, 0);
  };

  document.getElementById('shelf-grid')?.addEventListener('click', (event) => {
    if (event.target.closest('button.by, .cover-action')) return;
    const card = event.target.closest('.book.stack');
    if (!card) return;
    const trigger = card.querySelector('.stack-trigger');
    openStack(card, trigger);
  });

  stackDialogClose?.addEventListener('click', () => stackDialog.close());
  stackDialog.addEventListener('click', (event) => {
    if (event.target === stackDialog) stackDialog.close();
  });
  stackDialog.addEventListener('close', () => {
    disarm();
    if (lastStackTrigger?.isConnected) lastStackTrigger.focus();
    lastStackTrigger = null;
  });
}

const searchWrap = document.querySelector('.shelf-search');
const searchInput = document.getElementById('shelf-search');
const searchCount = document.getElementById('shelf-search-count');
const searchStatus = document.getElementById('shelf-search-status');
const searchClear = document.getElementById('shelf-search-clear');
const searchEmpty = document.getElementById('shelf-empty');
const searchEmptyText = document.getElementById('shelf-empty-text');
const searchEmptyClear = document.getElementById('shelf-empty-clear');

if (searchInput) {
  const fold = (value) =>
    (value || '')
      .normalize('NFD')
      .replace(/[\u0300-\u036f]/g, '')
      .toLowerCase();

  const indexBook = (el) => ({
    el,
    text: fold(
      `${el.querySelector('.name')?.textContent || ''} ${el.querySelector('.by')?.textContent || ''} ${el.dataset.series || ''}`
    ),
    visible: true,
  });

  const grid = document.getElementById('shelf-grid');
  const topBooks = [];
  const stacks = [];
  const items = [];

  Array.from(grid?.children || []).forEach((el) => {
    if (el.classList.contains('stack')) {
      const tpl = el.querySelector('template.stack-books');
      const frag = tpl ? tpl.content.cloneNode(true) : document.createDocumentFragment();
      const vols = Array.from(frag.children);
      stacks.push({ card: el, vols });
      vols.forEach((vol) => items.push(indexBook(vol)));
    } else if (el.classList.contains('book')) {
      topBooks.push(el);
      items.push(indexBook(el));
    }
  });

  if (items.length === 0) {
    if (searchWrap) searchWrap.hidden = true;
  } else {
    let flattened = false;

    const setFlattened = (next) => {
      if (flattened === next) return;
      flattened = next;
      if (next) {
        stacks.forEach(({ card, vols }) => {
          card.hidden = true;
          card.after(...vols);
        });
        if (grid) hydrateBooks(grid);
      } else {
        stacks.forEach(({ card, vols }) => {
          vols.forEach((vol) => vol.remove());
          card.hidden = false;
        });
        topBooks.forEach((el) => {
          el.hidden = false;
        });
        items.forEach((item) => {
          item.visible = true;
          item.el.hidden = false;
        });
      }
    };

    let urlTimer = null;
    const flushUrl = () => {
      clearTimeout(urlTimer);
      urlTimer = null;
      try {
        const url = new URL(location.href);
        const trimmed = searchInput.value.trim();
        if (trimmed) url.searchParams.set('q', trimmed);
        else url.searchParams.delete('q');
        if (url.href !== location.href) history.replaceState(null, '', url);
      } catch {}
    };

    const syncUrl = (immediate = false) => {
      if (immediate) {
        flushUrl();
        return;
      }
      clearTimeout(urlTimer);
      urlTimer = setTimeout(flushUrl, 250);
    };

    const applySearch = (announcePrefix = '') => {
      const raw = searchInput.value;
      const query = fold(raw).trim();
      const terms = query ? query.split(/\s+/) : [];
      let shown = items.length;

      if (terms.length > 0) {
        setFlattened(true);
        shown = 0;
        for (let i = 0; i < items.length; i += 1) {
          const item = items[i];
          let match = true;
          for (let j = 0; j < terms.length; j += 1) {
            if (!item.text.includes(terms[j])) {
              match = false;
              break;
            }
          }
          if (match) shown += 1;
          if (item.visible !== match) {
            item.visible = match;
            item.el.hidden = !match;
          }
        }
      } else {
        setFlattened(false);
      }

      if (armed && armed.closest('.book')?.hidden) disarm();
      if (searchClear) searchClear.hidden = raw.length === 0;
      if (searchCount) searchCount.textContent = query ? `${shown}/${items.length}` : '';
      if (searchEmpty) searchEmpty.hidden = !query || shown > 0;
      if (searchEmptyText && query && shown === 0) {
        searchEmptyText.textContent = `No books match “${raw.trim()}”.`;
      }
      if (searchStatus) {
        searchStatus.textContent = !query
          ? ''
          : shown === 0
            ? `No books match “${raw.trim()}”.`
            : `${announcePrefix}${shown} of ${items.length} books`;
      }
      syncUrl(Boolean(announcePrefix) || !raw);
    };

    const clearSearch = () => {
      searchInput.value = '';
      applySearch();
      searchInput.focus();
    };

    searchInput.addEventListener('input', () => applySearch());
    searchInput.addEventListener('search', () => applySearch());
    searchInput.addEventListener('blur', flushUrl);
    addEventListener('pagehide', flushUrl);
    searchInput.addEventListener('keydown', (event) => {
      if (event.key === 'Escape') {
        if (searchInput.value) {
          searchInput.value = '';
          applySearch();
        } else {
          searchInput.blur();
        }
      } else if (event.key === 'Enter') {
        if (window.matchMedia('(pointer: coarse)').matches) {
          searchInput.blur();
        } else {
          const first = document.querySelector('#shelf-grid .book:not([hidden]) .book-link');
          if (first) first.focus();
          else searchInput.blur();
        }
      }
    });

    searchClear?.addEventListener('click', clearSearch);
    searchEmptyClear?.addEventListener('click', clearSearch);

    document.addEventListener('click', (event) => {
      const authorBtn = event.target.closest('button.by');
      if (!authorBtn) return;
      event.preventDefault();
      event.stopPropagation();
      const author = authorBtn.dataset.author || authorBtn.textContent?.trim() || '';
      if (!author) return;
      if (stackDialog?.open) stackDialog.close();
      searchInput.value = author;
      applySearch(`Filtered by ${author}: `);
      if (window.scrollY > 40) window.scrollTo({ top: 0, behavior: 'smooth' });
    });

    document.addEventListener('keydown', (event) => {
      if (stackDialog?.open) return;
      if (
        event.key === 'Escape' &&
        searchInput.value &&
        event.target !== searchInput &&
        event.target?.closest?.('.shelf-grid')
      ) {
        searchInput.focus();
        searchInput.select();
        return;
      }
      if (
        event.key !== '/' ||
        event.metaKey ||
        event.ctrlKey ||
        event.altKey ||
        event.target === searchInput ||
        event.target?.isContentEditable ||
        /^(INPUT|TEXTAREA|SELECT)$/.test(event.target?.tagName || '')
      ) {
        return;
      }
      event.preventDefault();
      searchInput.focus();
      searchInput.select();
    });

    const initial = new URLSearchParams(location.search).get('q');
    if (initial !== null) searchInput.value = initial;
    if (searchInput.value) applySearch();
  }
}
