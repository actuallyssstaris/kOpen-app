pub fn first_image(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<img")?;
    let end = lower[start..]
        .find('>')
        .map(|offset| start + offset)
        .unwrap_or(lower.len());
    let tag = &lower[start..end];

    for key in ["src=", "xlink:href="] {
        for quote in ['"', '\''] {
            let needle = format!("{key}{quote}");

            if let Some(at) = tag.find(&needle) {
                let from = start + at + needle.len();
                let to = html[from..].find(quote)? + from;

                return Some(html[from..to].to_string());
            }
        }
    }

    None
}

pub fn resolve(base: &str, href: &str) -> String {
    let href = decode(href);

    if href.starts_with('/') {
        return href.trim_start_matches('/').to_string();
    }

    let mut parts: Vec<String> = base.split('/').map(str::to_string).collect();
    parts.pop();

    for segment in href.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other.to_string()),
        }
    }

    parts.join("/")
}

pub fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Some(byte) = std::str::from_utf8(&bytes[index + 1..index + 3])
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            {
                out.push(byte);
                index += 3;
                continue;
            }
        }

        out.push(bytes[index]);
        index += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_handles_multibyte_after_percent() {
        assert_eq!(decode("%é"), "%é");
        assert_eq!(decode("chap%201%25.xhtml"), "chap 1%.xhtml");
    }

    #[test]
    fn resolve_does_not_double_decode() {
        assert_eq!(resolve("text/ch1.xhtml", "../img/100%2520.png"), "img/100%20.png");
    }
}
