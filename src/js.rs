//! In-page scripts.

/// Numbered snapshot of interactive elements + visible text. Refs are stable across calls.
pub const SNAPSHOT: &str = r#"(() => {
  const SEL = 'a[href],button,input,textarea,select,summary,[role=button],[role=link],[role=checkbox],[role=radio],[role=tab],[role=menuitem],[role=option],[role=switch],[role=combobox],[role=textbox],[contenteditable=""],[contenteditable=true],[onclick],[tabindex]:not([tabindex="-1"])';
  window.__bumNext = window.__bumNext || 1;
  const vis = el => { const r = el.getBoundingClientRect(); if (r.width < 1 || r.height < 1) return null;
    const s = getComputedStyle(el); if (s.visibility === 'hidden' || s.display === 'none' || +s.opacity === 0) return null; return r; };
  const label = el => (el.getAttribute('aria-label') || el.innerText || el.value || el.placeholder || el.title || el.alt || el.name || '').replace(/\s+/g,' ').trim().slice(0, 80);
  const lines = []; const H = innerHeight;
  for (const el of document.querySelectorAll(SEL)) {
    const r = vis(el); if (!r) continue;
    if (!el.dataset.bumRef) el.dataset.bumRef = String(window.__bumNext++);
    const tag = el.tagName.toLowerCase(); const role = el.getAttribute('role') || (tag === 'input' ? 'input:' + (el.type || 'text') : tag);
    let extra = '';
    if (tag === 'input' || tag === 'textarea') extra = ` value=${JSON.stringify((el.type === 'password' ? '•'.repeat((el.value||'').length) : (el.value||'')).slice(0,60))}`;
    if (tag === 'select') extra = ` selected=${JSON.stringify(el.options[el.selectedIndex]?.text || '')} options=${JSON.stringify([...el.options].slice(0,15).map(o=>o.value))}`;
    if (el.checked) extra += ' checked';
    if (el.disabled) extra += ' disabled';
    if (tag === 'a') extra += ` href=${JSON.stringify((el.getAttribute('href')||'').slice(0,80))}`;
    const off = (r.bottom < 0 || r.top > H) ? ' (offscreen)' : '';
    lines.push(`[${el.dataset.bumRef}] ${role} ${JSON.stringify(label(el))}${extra}${off}`);
    if (lines.length >= 400) break;
  }
  const text = (document.body?.innerText || '').replace(/\n{3,}/g, '\n\n').slice(0, 6000);
  return { url: location.href, title: document.title, scroll: [scrollX, scrollY, document.documentElement.scrollHeight, H], elements: lines.join('\n'), text };
})()"#;

/// Returns an expression that scrolls the target into view and yields its center point.
pub fn locate(r#ref: Option<u32>, selector: Option<&str>) -> String {
    let q = match (r#ref, selector) {
        (Some(n), _) => format!("document.querySelector('[data-bum-ref=\"{n}\"]')"),
        (None, Some(s)) => format!("document.querySelector({})", serde_json::to_string(s).unwrap()),
        _ => "null".into(),
    };
    format!(
        r#"(() => {{ const el = {q}; if (!el) return null;
  el.scrollIntoView({{block:'center', inline:'center', behavior:'instant'}});
  const r = el.getBoundingClientRect();
  return {{ x: r.left + r.width/2, y: r.top + r.height/2, tag: el.tagName.toLowerCase() }}; }})()"#
    )
}

pub fn focus_and_clear(r#ref: Option<u32>, selector: Option<&str>, clear: bool) -> String {
    let q = match (r#ref, selector) {
        (Some(n), _) => format!("document.querySelector('[data-bum-ref=\"{n}\"]')"),
        (None, Some(s)) => format!("document.querySelector({})", serde_json::to_string(s).unwrap()),
        _ => "document.activeElement".into(),
    };
    format!(
        r#"(() => {{ const el = {q}; if (!el) return false; el.focus();
  if ({clear}) {{ if (el.select) el.select(); else document.execCommand('selectAll'); }} return true; }})()"#
    )
}

pub fn select_option(r#ref: Option<u32>, selector: Option<&str>, value: &str) -> String {
    let q = match (r#ref, selector) {
        (Some(n), _) => format!("document.querySelector('[data-bum-ref=\"{n}\"]')"),
        (None, Some(s)) => format!("document.querySelector({})", serde_json::to_string(s).unwrap()),
        _ => "null".into(),
    };
    let v = serde_json::to_string(value).unwrap();
    format!(
        r#"(() => {{ const el = {q}; if (!el || el.tagName !== 'SELECT') return 'not a <select>';
  const o = [...el.options].find(o => o.value === {v} || o.text.trim() === {v}); if (!o) return 'option not found';
  el.value = o.value; el.dispatchEvent(new Event('input', {{bubbles:true}})); el.dispatchEvent(new Event('change', {{bubbles:true}}));
  return 'selected ' + o.text; }})()"#
    )
}

/// Map of editable fields in the viewport, used by the mirror to open the phone keyboard
/// inside the tap gesture (no custom form).
pub const EDITABLES: &str = r#"(() => {
  const out = []; const W = innerWidth, H = innerHeight; const act = document.activeElement;
  const NOTEXT = ['button','submit','reset','checkbox','radio','file','image','range','color','hidden'];
  for (const el of document.querySelectorAll('input,textarea,[contenteditable=""],[contenteditable=true],[role=textbox]')) {
    if (el.tagName === 'INPUT' && NOTEXT.includes((el.type||'text').toLowerCase())) continue;
    if (el.disabled || el.readOnly) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.bottom < 0 || r.top > H || r.right < 0 || r.left > W) continue;
    out.push({ x: r.left, y: r.top, w: r.width, h: r.height,
      type: el.tagName === 'INPUT' ? (el.type || 'text') : 'text',
      mode: el.getAttribute('inputmode') || '', hint: el.getAttribute('enterkeyhint') || '',
      ac: el.getAttribute('autocomplete') || '', ml: el.tagName === 'TEXTAREA' || el.isContentEditable,
      focused: el === act });
    if (out.length >= 150) break;
  }
  return { vw: W, vh: H, items: out };
})()"#;

pub const FOCUSED: &str = r#"(() => { const el = document.activeElement;
  if (!el || el === document.body) return null;
  const ok = (el.tagName === 'INPUT' && !['button','submit','reset','checkbox','radio','file','image','range','color'].includes((el.type||'text').toLowerCase()))
    || el.tagName === 'TEXTAREA' || el.isContentEditable;
  if (!ok) return null; const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, w: r.width, h: r.height, type: el.tagName === 'INPUT' ? (el.type||'text') : 'text',
    mode: el.getAttribute('inputmode') || '', hint: el.getAttribute('enterkeyhint') || '', ml: el.tagName === 'TEXTAREA' || el.isContentEditable };
})()"#;

pub fn query(r#ref: Option<u32>, selector: Option<&str>) -> String {
    match (r#ref, selector) {
        (Some(n), _) => format!("document.querySelector('[data-bum-ref=\"{n}\"]')"),
        (None, Some(s)) => format!("document.querySelector({})", serde_json::to_string(s).unwrap()),
        _ => "document.activeElement".into(),
    }
}

/// Web Vitals from buffered performance entries (no library needed).
pub const VITALS: &str = r#"new Promise(res => {
  const out = {}; const nav = performance.getEntriesByType('navigation')[0];
  if (nav) { out.ttfb_ms = Math.round(nav.responseStart); out.dom_content_loaded_ms = Math.round(nav.domContentLoadedEventEnd); out.load_ms = Math.round(nav.loadEventEnd); out.transfer_kb = Math.round((nav.transferSize||0)/1024); }
  const fcp = performance.getEntriesByName('first-contentful-paint')[0]; if (fcp) out.fcp_ms = Math.round(fcp.startTime);
  let cls = 0;
  try { new PerformanceObserver(l => { for (const e of l.getEntries()) if (!e.hadRecentInput) cls += e.value; }).observe({ type: 'layout-shift', buffered: true }); } catch {}
  try { new PerformanceObserver(l => { const e = l.getEntries().at(-1); if (e) out.lcp_ms = Math.round(e.startTime); }).observe({ type: 'largest-contentful-paint', buffered: true }); } catch {}
  out.resources = performance.getEntriesByType('resource').length;
  out.js_heap_mb = performance.memory ? Math.round(performance.memory.usedJSHeapSize / 1048576) : undefined;
  setTimeout(() => { out.cls = Math.round(cls * 1000) / 1000; res(out); }, 150);
})"#;
