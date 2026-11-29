#![allow(deprecated)]
//! Device / network / locale emulation and raw CDP commands (developer mode).
use crate::mcp::EmulateP;
use anyhow::{Result, anyhow};
use chromiumoxide::{
    Page,
    cdp::browser_protocol::{
        emulation::{
            ClearDeviceMetricsOverrideParams, MediaFeature, SetCpuThrottlingRateParams, SetDeviceMetricsOverrideParams,
            SetEmulatedMediaParams, SetGeolocationOverrideParams, SetLocaleOverrideParams, SetTimezoneOverrideParams,
            SetTouchEmulationEnabledParams, SetUserAgentOverrideParams,
        },
        network::EmulateNetworkConditionsParams,
    },
};
use serde_json::Value;

/// Any CDP method with JSON params → JSON result.
#[derive(Debug, Clone)]
pub struct Raw {
    pub method: String,
    pub params: Value,
}
impl serde::Serialize for Raw {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.params.is_object() { self.params.serialize(s) } else { serde_json::json!({}).serialize(s) }
    }
}
impl chromiumoxide::types::Method for Raw {
    fn identifier(&self) -> chromiumoxide::types::MethodId {
        self.method.clone().into()
    }
}
impl chromiumoxide::types::Command for Raw {
    type Response = Value;
}

const IPHONE_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1";
const ANDROID_UA: &str = "Mozilla/5.0 (Linux; Android 15; Pixel 9) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Mobile Safari/537.36";

fn preset(name: &str) -> Option<(i64, i64, f64, bool, Option<&'static str>)> {
    Some(match name {
        "iphone" | "iphone-15" | "iphone-16" => (393, 852, 3.0, true, Some(IPHONE_UA)),
        "iphone-se" => (375, 667, 2.0, true, Some(IPHONE_UA)),
        "pixel" | "android" => (412, 915, 2.625, true, Some(ANDROID_UA)),
        "galaxy" => (384, 832, 2.8125, true, Some(ANDROID_UA)),
        "ipad" => (820, 1180, 2.0, true, Some("Mozilla/5.0 (iPad; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1")),
        "desktop" => (1280, 800, 1.0, false, None),
        "desktop-hd" => (1920, 1080, 1.0, false, None),
        _ => return None,
    })
}

pub async fn apply(page: &Page, p: &EmulateP) -> Result<Vec<String>> {
    let mut done = vec![];
    if p.reset.unwrap_or(false) {
        page.execute(ClearDeviceMetricsOverrideParams::default()).await?;
        let _ = page.execute(SetTouchEmulationEnabledParams::new(false)).await;
        let _ = page.execute(SetCpuThrottlingRateParams::new(1.0)).await;
        let _ = page.execute(EmulateNetworkConditionsParams::new(false, 0.0, -1.0, -1.0)).await;
        let _ = page.execute(SetEmulatedMediaParams::default()).await;
        let _ = page.execute(SetLocaleOverrideParams::default()).await;
        done.push("reset".into());
    }
    let pre = match &p.device {
        Some(d) => Some(preset(&d.to_lowercase()).ok_or_else(|| anyhow!("unknown device {d}"))?),
        None => None,
    };
    if pre.is_some() || p.width.is_some() || p.height.is_some() || p.dpr.is_some() || p.mobile.is_some() {
        let (w0, h0, d0, m0, _) = pre.unwrap_or((1280, 800, 1.0, false, None));
        let (w, h, dpr, mobile) = (p.width.unwrap_or(w0), p.height.unwrap_or(h0), p.dpr.unwrap_or(d0), p.mobile.unwrap_or(m0));
        page.execute(SetDeviceMetricsOverrideParams::new(w, h, dpr, mobile)).await?;
        let mut t = SetTouchEmulationEnabledParams::new(mobile);
        if mobile {
            t.max_touch_points = Some(5);
        }
        page.execute(t).await?;
        done.push(format!("{w}x{h}@{dpr}{}", if mobile { " mobile" } else { "" }));
    }
    if let Some(ua) = p.user_agent.as_deref().or(pre.and_then(|x| x.4)) {
        page.execute(SetUserAgentOverrideParams::new(ua)).await?;
        done.push("user agent".into());
    }
    if let (Some(lat), Some(lon)) = (p.latitude, p.longitude) {
        let mut g = SetGeolocationOverrideParams::default();
        g.latitude = Some(lat);
        g.longitude = Some(lon);
        g.accuracy = Some(10.0);
        page.execute(g).await?;
        done.push(format!("geo {lat},{lon}"));
    }
    if let Some(tz) = &p.timezone {
        page.execute(SetTimezoneOverrideParams::new(tz.clone())).await?;
        done.push(format!("tz {tz}"));
    }
    if let Some(l) = &p.locale {
        let mut c = SetLocaleOverrideParams::default();
        c.locale = Some(l.clone());
        page.execute(c).await?;
        done.push(format!("locale {l}"));
    }
    if let Some(cs) = &p.color_scheme {
        let mut m = SetEmulatedMediaParams::default();
        m.features = Some(vec![MediaFeature::new("prefers-color-scheme", cs.clone())]);
        page.execute(m).await?;
        done.push(format!("{cs} mode"));
    }
    if let Some(n) = &p.network {
        let (off, lat, down, up) = match n.as_str() {
            "offline" => (true, 0.0, 0.0, 0.0),
            "slow3g" => (false, 400.0, 50_000.0, 50_000.0),
            "fast3g" => (false, 150.0, 200_000.0, 93_750.0),
            _ => (false, 0.0, -1.0, -1.0),
        };
        page.execute(EmulateNetworkConditionsParams::new(off, lat, down, up)).await?;
        done.push(format!("network {n}"));
    }
    if let Some(r) = p.cpu_throttle {
        page.execute(SetCpuThrottlingRateParams::new(r.max(1.0))).await?;
        done.push(format!("cpu x{r}"));
    }
    if done.is_empty() {
        done.push("nothing changed".into());
    }
    Ok(done)
}
