<div align="center">

<img src="docs/logo.png" width="160">

# kOpen

**Your own Kobo cloud.**

Your books sync to the reader like store books, everyone at home gets their own shelf, and your libraries lend through it.

[![release](https://img.shields.io/github/v/release/actuallyssstaris/kopen?style=flat-square&color=bf0000)](https://github.com/actuallyssstaris/kopen/releases)
[![image](https://img.shields.io/badge/image-ghcr.io-141414?style=flat-square)](https://github.com/actuallyssstaris/kopen/pkgs/container/kopen)
[![license](https://img.shields.io/badge/license-AGPL--3.0-e8a33d?style=flat-square)](LICENSE)
![platform](https://img.shields.io/badge/platform-Kobo-555?style=flat-square)

[Install](#getting-started) · [Connect a Kobo](#connect-a-kobo) · [openDrive](docs/opendrive.md) · [Hosting](docs/hosting.md) · [Settings](#settings)

</div>

---

## How it works

The Kobo syncs with kOpen the same way it syncs with the Kobo Store. You change one
line in the Kobo's settings file and your books show up with their covers, series and
reading position, next to the books you bought from Kobo.

<table>
<tr>
<td width="50%" valign="top">

**On the Kobo**
- books, covers, series and collections
- reading position, kept in step with the web
- the Store tab shows your own library
- ratings and reviews
- loans that appear and go back on their own
- **WayPoint**: switch between kOpen and Kobo from a menu

</td>
<td width="50%" valign="top">

**In the browser**
- **kOpen Store**: shelves, search, series, authors, stats
- search inside books, recommendations, reading time
- a reader that works offline
- upload EPUB, PDF and comics (manga converted for Kobo)
- edit details, fetch covers from Open Library
- private books, wishlists, quotas

</td>
</tr>
<tr>
<td width="50%" valign="top">

**openDrive**
- lend your own DRM-free books: copies, due dates, holds
- several library cards per person
- browse OPDS catalogs and the Internet Archive
- OverDrive libraries open on their own site

</td>
<td width="50%" valign="top">

**For the household**
- accounts with invites and roles
- two-step sign-in, OpenID Connect, GitHub
- password resets by mail
- backups and per-person data export

</td>
</tr>
</table>

## Getting started

```yaml
services:
  kopen:
    image: ghcr.io/actuallyssstaris/kopen:latest
    restart: unless-stopped
    ports: ["80:3000"]
    environment:
      PUBLIC_URL: http://192.168.1.10
      API_KEY: pick-a-secret
    volumes:
      - ./books:/library
      - ./data:/app/data
```

1. Run `docker compose up -d`.
2. Open `http://192.168.1.10`, sign in as **admin** with your `API_KEY`, choose a password.
3. Drop books into `./books` or upload them from the **Add books** button.

## Connect a Kobo

Plug the Kobo in and edit `.kobo/Kobo/Kobo eReader.conf`:

```ini
[OneStoreServices]
api_endpoint=http://192.168.1.10/<your sync key>/kobo
```

Your sync key is on the **Account** page. Eject, press **Sync**.

## Settings

| Variable | |
|---|---|
| `PUBLIC_URL` | address the Kobo and browsers use |
| `API_KEY` | first admin password |
| `LIBRARY_PATH` | your books (default `/library`) |
| `DATA_DIR` | accounts, loans, covers (default `/app/data`) |
| `TRUST_PROXY` | `1` behind a reverse proxy |
| `SMTP_HOST` `SMTP_PORT` `SMTP_USER` `SMTP_PASSWORD` `SMTP_FROM` | mail for invites and resets |
| `OIDC_ISSUER` `OIDC_CLIENT_ID` `OIDC_CLIENT_SECRET` | sign in with your identity provider |
| `GITHUB_CLIENT_ID` `GITHUB_CLIENT_SECRET` | sign in with GitHub |
| `OVERDRIVE_CLIENT_KEY` `OVERDRIVE_CLIENT_SECRET` | OverDrive search inside kOpen |
| `LIBRARY_TRASH` | `off` deletes books outright |

Going online with HTTPS: see [hosting](docs/hosting.md). Backups: see [backups](docs/backups.md).

<details>
<summary><b>What's where</b></summary>

- `src/kobo/` - the Kobo sync and store API
- `src/library/` - scanning, progress, edits, lending, catalogs, search
- `src/accounts/` - users, sessions, sign-in, mail, limits
- `src/web/` - kOpen Store
- `src/read/` - the web reader
- `src/drop/` - uploads and manga conversion
- `ci/` - end-to-end smoke test

</details>

## Credits

- [tswh0/kobink](https://github.com/tswh0/kobink) and [potatoeggy/kobink](https://github.com/potatoeggy/kobink) - where kOpen started
- [KCC](https://github.com/ciromattia/kcc) - manga and comic conversion
- [Open Library](https://openlibrary.org) - book details and covers

<div align="center">

<sub>Not affiliated with Rakuten Kobo or OverDrive. kOpen never removes DRM: loans arrive exactly as libraries issue them.<br>
AGPL-3.0, see <a href="LICENSE">LICENSE</a>.</sub>

</div>
