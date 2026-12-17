//! 天气（2026-11-16 用户决定：Open-Meteo，直连，城市在设置里填）。
//!
//! 只发出两样东西：城市名（换经纬度）和经纬度（取预报）。不带任何用户标识、不需要密钥。
//! 直连：显式关掉 reqwest 的环境变量代理，免得走到需要认证的本机代理上（17890 会回 407）。

use std::time::Duration;

use serde::Deserialize;

use crate::orchestrator::result::ToolResult;

const TOOL: &str = "weather.get";
const TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug, Deserialize)]
struct GeoResp {
    #[serde(default)]
    results: Vec<GeoPlace>,
}

#[derive(Debug, Deserialize)]
struct GeoPlace {
    name: String,
    latitude: f64,
    longitude: f64,
}

#[derive(Debug, Deserialize)]
struct Forecast {
    current: Option<Current>,
    daily: Option<Daily>,
}

#[derive(Debug, Deserialize)]
struct Current {
    temperature_2m: f64,
    weather_code: i64,
}

#[derive(Debug, Deserialize)]
struct Daily {
    weather_code: Vec<i64>,
    temperature_2m_max: Vec<f64>,
    temperature_2m_min: Vec<f64>,
    #[serde(default)]
    precipitation_probability_max: Vec<Option<f64>>,
}

/// WMO 天气代码 → 中文
pub fn describe(code: i64) -> &'static str {
    match code {
        0 => "晴",
        1 => "大致晴朗",
        2 => "多云",
        3 => "阴",
        45 | 48 => "有雾",
        51 | 53 | 55 => "毛毛雨",
        56 | 57 => "冻毛毛雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 | 67 => "冻雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        77 => "米雪",
        80 | 81 => "阵雨",
        82 => "强阵雨",
        85 | 86 => "阵雪",
        95 => "雷阵雨",
        96 | 99 => "雷阵雨伴冰雹",
        _ => "天气不明",
    }
}

const DAY_NAME: [&str; 3] = ["今天", "明天", "后天"];

/// 拼一句给模型转述用的事实（也是模板回复）
pub fn summarize(city: &str, day: usize, f: &Forecast) -> Option<String> {
    let d = f.daily.as_ref()?;
    let code = *d.weather_code.get(day)?;
    let (lo, hi) = (*d.temperature_2m_min.get(day)?, *d.temperature_2m_max.get(day)?);
    let mut s = format!("{city}{}{}，{:.0}–{:.0}°C", DAY_NAME[day.min(2)], describe(code), lo, hi);
    if day == 0 {
        if let Some(c) = &f.current {
            s.push_str(&format!("，现在 {:.0}°C、{}", c.temperature_2m, describe(c.weather_code)));
        }
    }
    if let Some(Some(p)) = d.precipitation_probability_max.get(day) {
        s.push_str(&format!("，降水概率 {p:.0}%"));
    }
    Some(s)
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| format!("联网组件初始化失败：{e}"))
}

pub async fn get(enabled: bool, city: &str, day: u64) -> ToolResult {
    let city = city.trim();
    if !enabled {
        return ToolResult::failed(TOOL, "天气联网在设置里关着，我现在查不了");
    }
    if city.is_empty() {
        return ToolResult::failed(TOOL, "还不知道你在哪个城市：在设置「天气」里填一下城市就能查");
    }
    let day = (day as usize).min(2);
    let http = match client() {
        Ok(c) => c,
        Err(e) => return ToolResult::failed(TOOL, e),
    };
    let geo: GeoResp = match http
        .get("https://geocoding-api.open-meteo.com/v1/search")
        .query(&[("name", city), ("count", "1"), ("language", "zh"), ("format", "json")])
        .send()
        .await
    {
        Ok(r) => match r.json().await {
            Ok(g) => g,
            Err(e) => return ToolResult::failed(TOOL, format!("天气服务返回看不懂：{e}")),
        },
        Err(e) => return ToolResult::failed(TOOL, format!("连不上天气服务（{}）", short_err(&e))),
    };
    let Some(place) = geo.results.into_iter().next() else {
        return ToolResult::failed(TOOL, format!("没找到「{city}」这个城市，换个写法试试（比如「北京」「Shanghai」）"));
    };
    let forecast: Forecast = match http
        .get("https://api.open-meteo.com/v1/forecast")
        .query(&[
            ("latitude", place.latitude.to_string()),
            ("longitude", place.longitude.to_string()),
            ("current", "temperature_2m,weather_code".to_string()),
            ("daily", "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max".to_string()),
            ("timezone", "auto".to_string()),
            ("forecast_days", "3".to_string()),
        ])
        .send()
        .await
    {
        Ok(r) => match r.json().await {
            Ok(f) => f,
            Err(e) => return ToolResult::failed(TOOL, format!("天气服务返回看不懂：{e}")),
        },
        Err(e) => return ToolResult::failed(TOOL, format!("连不上天气服务（{}）", short_err(&e))),
    };
    match summarize(&place.name, day, &forecast) {
        Some(text) => ToolResult::success(TOOL, text).with_evidence(vec![
            "source: open-meteo.com".into(),
            format!("place: {} ({:.2}, {:.2})", place.name, place.latitude, place.longitude),
        ]),
        None => ToolResult::failed(TOOL, "天气服务没给出这一天的预报"),
    }
}

fn short_err(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "超时"
    } else if e.is_connect() {
        "网络不通"
    } else {
        "请求失败"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_reads_today_and_tomorrow() {
        let f: Forecast = serde_json::from_value(serde_json::json!({
            "current": { "temperature_2m": 15.4, "weather_code": 2 },
            "daily": {
                "weather_code": [3, 61, 0],
                "temperature_2m_max": [18.2, 14.0, 20.0],
                "temperature_2m_min": [11.6, 9.0, 8.0],
                "precipitation_probability_max": [10, 80, null]
            }
        }))
        .unwrap();
        assert_eq!(summarize("北京", 0, &f).unwrap(), "北京今天阴，12–18°C，现在 15°C、多云，降水概率 10%");
        assert_eq!(summarize("北京", 1, &f).unwrap(), "北京明天小雨，9–14°C，降水概率 80%");
        assert_eq!(summarize("北京", 2, &f).unwrap(), "北京后天晴，8–20°C");
        assert!(summarize("北京", 5, &f).is_none());
    }
}
