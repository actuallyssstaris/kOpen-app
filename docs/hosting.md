<div align="center">

<img src="logo.png" width="96">

# Hosting

</div>

---

## At home

Run kOpen on any machine on your network and use its address as `PUBLIC_URL`.
That is enough for Kobos and browsers at home.

## On the internet

Put kOpen behind a reverse proxy that handles HTTPS, and tell kOpen to trust it:

```yaml
environment:
  PUBLIC_URL: https://books.example.com
  TRUST_PROXY: "1"
```

### Caddy

```
books.example.com {
    reverse_proxy kopen:3000
}
```

### nginx

```nginx
server {
    listen 443 ssl;
    server_name books.example.com;
    client_max_body_size 500m;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Proto https;
    }
}
```

Kobo firmware accepts HTTPS with a normal certificate (Let's Encrypt works).

## Checks

- `GET /healthz` answers `ok` — for Docker, uptime monitors and load balancers
- **Admin → Health** shows version, uptime, books, users and disk use

## Updates

```sh
docker compose pull && docker compose up -d
```

Data from older versions is moved into place on start.
