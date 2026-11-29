//! Chrome extension management: install from Web Store / CRX / ZIP / unpacked folder,
//! remove, enable/disable. Extensions load via --load-extension; changes restart the
//! profile's Chrome and reopen its tabs.
use crate::manager::Manager;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Chrome's extension id: first 128 bits of sha256, hex mapped 0-f → a-p.
pub fn id_from_bytes(b: &[u8]) -> String {
    let h = Sha256::digest(b);
    hex::encode(&h[..16]).chars().map(|c| (b'a' + c.to_digit(16).unwrap() as u8) as char).collect()
}

fn id_from_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        let w: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        id_from_bytes(&w)
    } else {
        id_from_bytes(s.as_bytes())
    }
}

fn is_ext_id(s: &str) -> bool {
    s.len() == 32 && s.chars().all(|c| ('a'..='p').contains(&c))
}

fn webstore_id(src: &str) -> Option<String> {
    if is_ext_id(src) {
        return Some(src.to_string());
    }
    if src.contains("chromewebstore.google.com") || src.contains("chrome.google.com/webstore") {
        return src.split(['/', '?', '#']).find(|seg| is_ext_id(seg)).map(String::from);
    }
    None
}

/// Split a CRX (v2/v3) into (zip bytes, public key if found).
fn unpack_crx(data: &[u8], want_id: Option<&str>) -> Result<(Vec<u8>, Option<Vec<u8>>)> {
    if data.len() < 16 || &data[..4] != b"Cr24" {
        if data.starts_with(b"PK") {
            return Ok((data.to_vec(), None));
        }
        bail!("not a CRX or ZIP file");
    }
    let u32le = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as usize;
    match u32le(4) {
        2 => {
            let (kl, sl) = (u32le(8), u32le(12));
            let key = data[16..16 + kl].to_vec();
            Ok((data[16 + kl + sl..].to_vec(), Some(key)))
        }
        3 => {
            let hl = u32le(8);
            let header = &data[12..12 + hl];
            let zip = data[12 + hl..].to_vec();
            // CrxFileHeader { repeated AsymmetricKeyProof sha256_with_rsa = 2; sha256_with_ecdsa = 3; }
            // AsymmetricKeyProof { bytes public_key = 1; bytes signature = 2; }
            let mut keys = vec![];
            let mut i = 0;
            while i < header.len() {
                let (tag, n) = varint(&header[i..]);
                i += n;
                let (field, wt) = (tag >> 3, tag & 7);
                if wt != 2 {
                    break;
                }
                let (len, n) = varint(&header[i..]);
                i += n;
                let body = &header[i..(i + len as usize).min(header.len())];
                i += len as usize;
                if field == 2 || field == 3 {
                    let mut j = 0;
                    while j < body.len() {
                        let (t, n) = varint(&body[j..]);
                        j += n;
                        let (l, n) = varint(&body[j..]);
                        j += n;
                        if t >> 3 == 1 {
                            keys.push(body[j..(j + l as usize).min(body.len())].to_vec());
                        }
                        j += l as usize;
                    }
                }
            }
            let key = match want_id {
                Some(id) => keys.iter().find(|k| id_from_bytes(k) == id).cloned(),
                None => None,
            }
            .or_else(|| keys.first().cloned());
            Ok((zip, key))
        }
        v => bail!("unsupported CRX version {v}"),
    }
}

fn varint(b: &[u8]) -> (u64, usize) {
    let mut v = 0u64;
    for (i, byte) in b.iter().enumerate().take(10) {
        v |= ((byte & 0x7f) as u64) << (7 * i);
        if byte & 0x80 == 0 {
            return (v, i + 1);
        }
    }
    (v, b.len())
}

fn read_manifest(dir: &Path) -> Result<Value> {
    let m: Value = serde_json::from_str(&fs::read_to_string(dir.join("manifest.json")).context("manifest.json missing")?)?;
    Ok(m)
}

fn display_name(dir: &Path, m: &Value) -> String {
    let raw = m["name"].as_str().unwrap_or("extension").to_string();
    if let Some(key) = raw.strip_prefix("__MSG_").and_then(|s| s.strip_suffix("__")) {
        let loc = m["default_locale"].as_str().unwrap_or("en");
        for l in [loc, "en", "en_US"] {
            if let Ok(t) = fs::read_to_string(dir.join("_locales").join(l).join("messages.json"))
                && let Ok(v) = serde_json::from_str::<Value>(&t)
                && let Some(obj) = v.as_object()
                && let Some((_, e)) = obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))
                && let Some(msg) = e["message"].as_str()
            {
                return msg.to_string();
            }
        }
    }
    raw
}

/// Find the folder that actually holds manifest.json (zips sometimes nest one level).
fn manifest_root(dir: &Path) -> Result<PathBuf> {
    if dir.join("manifest.json").exists() {
        return Ok(dir.to_path_buf());
    }
    for e in fs::read_dir(dir)?.flatten() {
        if e.path().join("manifest.json").exists() {
            return Ok(e.path());
        }
    }
    bail!("no manifest.json in {}", dir.display())
}

async fn fetch(url: &str) -> Result<Vec<u8>> {
    let c = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36")
        .build()?;
    Ok(c.get(url).send().await?.error_for_status()?.bytes().await?.to_vec())
}

pub async fn install(m: &Manager, profile: &str, source: &str) -> Result<Value> {
    crate::manager::validate_profile(profile)?;
    let base = m.cfg.data_dir.join("extensions").join(profile);
    fs::create_dir_all(&base)?;
    let src = source.trim();

    let (root, id, origin) = if let Some(id) = webstore_id(src) {
        let url = format!(
            "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=140.0.0.0&acceptformat=crx2,crx3&x=id%3D{id}%26installsource%3Dondemand%26uc"
        );
        let data = fetch(&url).await.context("download from Chrome Web Store")?;
        let root = write_package(&base, &data, Some(&id))?;
        (root, id, format!("webstore:{}", webstore_id(src).unwrap()))
    } else if src.starts_with("http://") || src.starts_with("https://") {
        let data = fetch(src).await?;
        let root = write_package(&base, &data, None)?;
        let id = id_for(&root)?;
        (root, id, src.to_string())
    } else {
        let p = PathBuf::from(src);
        if p.is_dir() {
            let root = crate::chrome::canon(&manifest_root(&p)?)?;
            let id = id_for(&root)?;
            let o = format!("unpacked:{}", root.display());
            (root, id, o)
        } else if p.is_file() {
            let data = fs::read(&p)?;
            let root = write_package(&base, &data, None)?;
            let id = id_for(&root)?;
            (root, id, format!("file:{}", p.display()))
        } else {
            bail!("source not found: give a Web Store id/URL, a .crx/.zip URL or path, or an unpacked folder");
        }
    };
    let man = read_manifest(&root)?;
    let name = display_name(&root, &man);
    let version = man["version"].as_str().unwrap_or("").to_string();
    m.db.add_extension(profile, &id, &root.to_string_lossy(), &name, &version, &origin)?;
    m.restart_profile_if_running(profile).await?;
    Ok(json!({ "id": id, "name": name, "version": version, "path": root, "profile": profile,
               "manifest_version": man["manifest_version"], "popup": popup_path(&man), "options": options_path(&man) }))
}

fn id_for(root: &Path) -> Result<String> {
    let man = read_manifest(root)?;
    if let Some(k) = man["key"].as_str()
        && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(k.trim())
    {
        return Ok(id_from_bytes(&bytes));
    }
    Ok(id_from_path(&crate::chrome::canon(&root)?))
}

fn write_package(base: &Path, data: &[u8], want_id: Option<&str>) -> Result<PathBuf> {
    let (zip, key) = unpack_crx(data, want_id)?;
    let tmp = base.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
    crate::chrome::extract_zip(&zip, &tmp)?;
    let root = manifest_root(&tmp)?;
    if let Some(k) = key {
        let mut man = read_manifest(&root)?;
        if man.get("key").is_none() {
            man["key"] = json!(base64::engine::general_purpose::STANDARD.encode(&k));
            fs::write(root.join("manifest.json"), serde_json::to_vec_pretty(&man)?)?;
        }
    }
    let id = id_for(&root).unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string());
    let dest = base.join(&id);
    if dest.exists() {
        fs::remove_dir_all(&dest)?;
    }
    fs::rename(&root, &dest)?;
    let _ = fs::remove_dir_all(&tmp);
    let dest = crate::chrome::canon(&dest)?;
    // unpacked id without a key depends on the final path
    Ok(dest)
}

pub fn popup_path(m: &Value) -> Option<String> {
    m["action"]["default_popup"].as_str().or(m["browser_action"]["default_popup"].as_str()).or(m["page_action"]["default_popup"].as_str()).map(String::from)
}
pub fn options_path(m: &Value) -> Option<String> {
    m["options_ui"]["page"].as_str().or(m["options_page"].as_str()).map(String::from)
}

pub async fn remove(m: &Manager, profile: &str, id: &str) -> Result<()> {
    let path = m.db.remove_extension(profile, id)?.ok_or_else(|| anyhow!("extension {id} not installed in profile {profile}"))?;
    let managed = m.cfg.data_dir.join("extensions");
    let p = PathBuf::from(&path);
    if p.starts_with(crate::chrome::canon(&managed).unwrap_or(managed)) {
        let _ = fs::remove_dir_all(&p);
    }
    m.restart_profile_if_running(profile).await
}

pub async fn set_enabled(m: &Manager, profile: &str, id: &str, on: bool) -> Result<()> {
    if m.db.set_extension_enabled(profile, id, on)? == 0 {
        bail!("extension {id} not installed in profile {profile}");
    }
    m.restart_profile_if_running(profile).await
}

pub fn list(m: &Manager, profile: &str) -> Result<Vec<Value>> {
    let mut v = m.db.list_extensions(profile)?;
    for e in &mut v {
        if let Some(p) = e["path"].as_str()
            && let Ok(man) = read_manifest(Path::new(p))
        {
            e["popup"] = json!(popup_path(&man));
            e["options"] = json!(options_path(&man));
            e["permissions"] = man["permissions"].clone();
        }
    }
    Ok(v)
}

/// URL of an extension page ("popup", "options", or a relative path).
pub fn page_url(m: &Manager, profile: &str, id: &str, page: &str) -> Result<String> {
    let ext = list(m, profile)?.into_iter().find(|e| e["id"] == id).ok_or_else(|| anyhow!("extension {id} not installed"))?;
    let rel = match page {
        "popup" => ext["popup"].as_str().map(String::from).ok_or_else(|| anyhow!("extension has no popup"))?,
        "options" => ext["options"].as_str().map(String::from).ok_or_else(|| anyhow!("extension has no options page"))?,
        p => p.trim_start_matches('/').to_string(),
    };
    Ok(format!("chrome-extension://{id}/{rel}"))
}
