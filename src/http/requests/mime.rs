use laravel::http::UploadedFile;
use std::{fs::File, io::Read};

pub(super) fn allowed(file: &UploadedFile, extensions: &str) -> bool {
    let allowed = |name| extensions.split(',').any(|ext| ext == name);
    if !allowed("php")
        && file.client_name().rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.trim().to_ascii_lowercase().as_str(),
                "php" | "php3" | "php4" | "php5" | "php7" | "php8" | "phtml" | "phar"
            )
        })
    {
        return false;
    }
    match guess(file).and_then(extension) {
        Some("jpg") => allowed("jpg") || allowed("jpeg"),
        Some(ext) => allowed(ext),
        None => false,
    }
}

// Symfony MimeTypes v7.4.19: only the first extension matters to File::guessExtension().
fn extension(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/acrobat"
        | "application/nappdf"
        | "application/pdf"
        | "application/x-pdf"
        | "image/pdf" => "pdf",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/vnd.rar" | "application/x-rar" | "application/x-rar-compressed" => "rar",
        "application/x-zip" | "application/x-zip-compressed" | "application/zip" => "zip",
        "image/jpeg" | "image/pjpeg" => "jpg",
        "image/png" => "png",
        "text/plain" => "txt",
        "text/markdown" | "text/x-markdown" => "md",
        _ => return None,
    })
}

pub(super) fn guess(file: &UploadedFile) -> Option<&str> {
    let mut head = Vec::new();
    File::open(file.path())
        .ok()?
        .take(65536)
        .read_to_end(&mut head)
        .ok()?;
    let bytes = head.as_slice();
    let detected = file.content_type();
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return (bytes.get(8..16) == Some(b"\0\0\0\x0dIHDR")
            || (bytes.get(8..16) == Some(b"\0\0\0\x04CgBI")
                && bytes.get(24..32) == Some(b"\0\0\0\x0dIHDR")))
        .then_some("image/png");
    }
    if bytes.len() >= 4 && bytes.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"Rar!\x1a\x07\x00") || bytes.starts_with(b"Rar!\x1a\x07\x01\x00") {
        return Some("application/x-rar");
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return zip_mime(bytes, detected);
    }
    if bytes.starts_with(b"PK\x05\x06") || bytes.starts_with(b"PK\x07\x08PK\x03\x04") {
        return Some("application/zip");
    }
    if detected.is_some() && !matches!(detected, Some("application/pdf" | "image/jpeg")) {
        return detected;
    }
    if bytes.windows(5).take(1025).any(|marker| marker == b"%PDF-") {
        return Some("application/pdf");
    }
    text_mime(bytes)
}

fn zip_mime<'a>(bytes: &[u8], detected: Option<&'a str>) -> Option<&'a str> {
    const LOCAL_HEADER: &[u8] = b"PK\x03\x04";
    let find_header = |start| {
        bytes
            .get(start..)?
            .windows(4)
            .take(6000)
            .position(|window| window == LOCAL_HEADER)
            .map(|pos| start + pos)
    };
    let entry_name = |offset: usize| {
        let header = bytes.get(offset..)?;
        let length = u16::from_le_bytes(header.get(26..28)?.try_into().ok()?) as usize;
        header.get(30..30 + length)
    };
    let mut entry = Some(0);
    for index in 0..4 {
        let Some(offset) = entry else { break };
        let name = entry_name(offset)?;
        if name.starts_with(b"word/") {
            return Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document");
        }
        if name.starts_with(b"ppt/") {
            return Some(
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            );
        }
        if name.starts_with(b"xl/") || name.starts_with(b"visio/") {
            return None;
        }
        // libmagic skips the second header and retries twice from 26 bytes into the filename.
        entry = if index == 0 {
            if ![
                b"[Content_Types].xml".as_slice(),
                b"_rels/.rels",
                b"docProps",
                b"customXml",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
            {
                break;
            }
            let compressed_size = u32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?) as usize;
            compressed_size
                .checked_add(49)
                .and_then(find_header)
                .and_then(|second| find_header(second + 30))
        } else {
            find_header(offset + 56)
        };
    }
    if bytes.get(4..6) == Some(b"\0\0") {
        return None;
    }
    match detected {
        Some(mime)
            if !matches!(
                mime,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                    | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            ) =>
        {
            Some(mime)
        }
        _ => Some("application/zip"),
    }
}

fn text_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 2 {
        return None;
    }
    let raw = bytes;
    let text;
    let bytes = if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff") {
        let (units, remainder) = bytes[2..].as_chunks::<2>();
        if !remainder.is_empty() {
            return None;
        }
        let decode = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        text = String::from_utf16(&units.iter().copied().map(decode).collect::<Vec<_>>()).ok()?;
        text.as_bytes()
    } else {
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
    };
    if bytes
        .iter()
        .any(|&byte| matches!(byte, 0..=6 | 14..=26 | 28..=31 | 127))
    {
        return None;
    }
    let start = bytes.trim_ascii_start();
    let prefix = start[..start.len().min(128)].to_ascii_lowercase();
    if [
        b"#!".as_slice(),
        b"<?xml",
        b"<?php",
        b"<!doctype html",
        b"<html",
        b"<head",
        b"<body",
        b"<svg",
        b"%!ps",
    ]
    .iter()
    .any(|signature| prefix.starts_with(signature))
        || matches!(start.first(), Some(b'{' | b'['))
            && serde_json::from_slice::<serde_json::Value>(start).is_ok()
        || is_csv(raw)
    {
        return None;
    }
    Some("text/plain")
}

fn is_csv(bytes: &[u8]) -> bool {
    let mut bytes = bytes.iter().copied().peekable();
    let mut completed_rows = 0;
    let mut expected_commas = 0;
    let mut commas = 0;
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                while let Some(quoted) = bytes.next() {
                    if quoted == b'"' && bytes.next_if_eq(&b'"').is_none() {
                        break;
                    }
                }
            }
            b',' => commas += 1,
            b'\n' => {
                if commas == 0 || (completed_rows > 0 && commas != expected_commas) {
                    return false;
                }
                completed_rows += 1;
                if completed_rows == 10 {
                    break;
                }
                expected_commas = commas;
                commas = 0;
            }
            _ => {}
        }
    }
    completed_rows >= 2
}
