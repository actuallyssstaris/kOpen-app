# Kobo API

What a Clara Colour on 4.46.23852 asks `storeapi.kobo.com/v1` for. Recorded 2026-12-06: sync, store, reading, collections, wishlist, rating.

| Request | Used for | kopen |
| --- | --- | --- |
| `GET /initialization` | list of every URL the device uses | Kobo's, with sync and covers pointed at kopen |
| `GET /library/sync` | library changes, paged by `x-kobo-sync: continue` | own books + Kobo's |
| `GET /library/{id}/metadata` | book details | own or Kobo |
| `GET/PUT /library/{id}/state` | reading position, finished | own or Kobo |
| `POST /library/{id}` | add a book to the library (sample, purchase) | Kobo |
| `POST /library/tags` | new collection | Kobo |
| `GET /user/profile`, `/user/wishlist`, `/user/reviews`, `/user/recommendations`, `/user/loyalty/benefits` | account and store | Kobo |
| `POST /user/wishlist/items`, `/user/recommendations/feedback` | store | Kobo |
| `GET /products/...`, `/deals`, `/assets` | store pages, prices, series, reviews | Kobo |
| `POST /products/{id}/rating/{n}` | rate a book | Kobo |
| `POST /analytics/event`, `/analytics/gettests` | tracking | Kobo |

Not seen here, because the device sends them to other hosts listed in `/initialization`:

- highlights and notes (`reading_services_host`)
- sign-in (`auth.kobobooks.com`)
- book files (Kobo's CDN)
