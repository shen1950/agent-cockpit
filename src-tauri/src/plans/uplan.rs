use serde_json::{json, Value};

pub(super) const URL: &str = "https://maas.unisound.com/manager/u-plan/subscription/current";

pub(super) fn preset() -> Value {
    json!({
        "id": "uplan", "product": "云知声 U Plan", "name": "每周积分", "unit": "credits",
        "homepage": "https://maas.unisound.com/admin/subscript",
        "hint": "填写云知声控制台的登录 Cookie 后读取周积分。套餐专属 API Key 用于模型调用。",
        "source": {
            "kind": "web", "method": "get", "url": URL,
            "headers": "{}", "map": {
                "list": "result", "label": "planCode", "total": "weeklyPointsTotal",
                "used": "weeklyPointsUsed", "left": "weeklyPointsRemain", "expires": "periodEnd",
                "expires_unit": "text", "unit": "credits"
            }
        }
    })
}

fn points(value: &Value) -> Option<f64> {
    super::num(value)
        .filter(|n| n.is_finite())
        .map(|n| n.max(0.0))
}

/// The console supplies rounded countdowns at the time of the request.
/// Keep these separate from periodEnd, the only date used by expiry alerts.
fn countdown(
    detail: &Value,
    short: &str,
    first: (&str, &str),
    second: (&str, &str),
) -> Option<String> {
    if detail[short].as_bool() == Some(true) {
        return Some(format!("不到 1 {}", second.1));
    }
    let first_value = detail[first.0].as_u64();
    let second_value = detail[second.0].as_u64();
    if first_value.is_none() && second_value.is_none() {
        return None;
    }
    let parts: Vec<_> = [(first_value, first.1), (second_value, second.1)]
        .into_iter()
        .filter_map(|(v, unit)| v.filter(|&n| n > 0).map(|n| format!("{n} {unit}")))
        .collect();
    Some(if parts.is_empty() {
        "即将重置".into()
    } else {
        parts.join(" ")
    })
}

/// Return only quota fields. The same provider response can contain an API key.
pub(super) fn snapshot(body: &Value) -> Result<(Value, Value), String> {
    let code = body
        .get("errorCode")
        .filter(|v| !v.is_null())
        .unwrap_or(&body["code"]);
    let code = code
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| code.to_string());
    if !matches!(
        code.as_str(),
        "0" | "1000000" | "1010000" | "1020000" | "1040000"
    ) && body["error_code"].as_i64() != Some(0)
    {
        return Err(if code == "1" {
            "云知声控制台未登录或会话已过期，请在套餐编辑页更新 Cookie"
        } else {
            "云知声未能返回订阅信息，请检查控制台后重试"
        }
        .into());
    }
    let detail = body
        .get("result")
        .filter(|v| v.is_object())
        .ok_or("当前账号没有可读取的 U Plan 订阅")?;
    let total = points(&detail["weeklyPointsTotal"]).ok_or("云知声未返回本周积分总额")?;
    let used = points(&detail["weeklyPointsUsed"]);
    let left = points(&detail["weeklyPointsRemain"])
        .or_else(|| used.map(|n| (total - n).max(0.0)))
        .ok_or("云知声未返回本周积分余额")?;
    let expiry = &detail["periodEnd"];
    let time_unit = if super::num(expiry).is_some_and(|v| v >= 1e11) {
        "ms"
    } else {
        "s"
    };
    let weekly = json!({
        "resource_id": "uplan-weekly", "label": "本周积分", "unit": "credits",
        "total": total, "used": used, "left": left,
        "expires_on": super::expires_text(Some(expiry), time_unit),
    });

    let gifts = detail["giftQuotas"].as_array().map(|rows| {
        rows.iter().filter_map(|row| {
            let model = row["modelId"].as_str()?.trim();
            if model.is_empty() { return None; }
            let display_unit = row["displayUnit"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let unit = row["unit"].as_str().unwrap_or("").trim();
            let unit_label = display_unit.unwrap_or_else(|| match unit.to_ascii_uppercase().as_str() {
                "DURATION" | "HOUR" | "HOURS" | "MS" | "小时" => "小时",
                "CHAR" | "CHARS" | "CHARACTER" | "字" => "字",
                "CREDIT" | "CREDITS" => "积分",
                "" | "TOKEN" | "TOKENS" => "Token",
                _ => unit,
            });
            Some(json!({
                "model": model, "unit": unit_label,
                "left": points(&row["remainAmount"]), "total": points(&row["totalAmount"]),
                "display_left": row["displayAmount"].as_str().map(str::trim).filter(|s| !s.is_empty()),
            }))
        }).collect::<Vec<_>>()
    });
    let windows = json!({
        "gifts": gifts,
        "tier": detail["planCode"].as_str(),
        "status": detail["status"].as_str(),
        "points_available": detail["pointsAvailable"].as_bool(),
        "weekly_reset": countdown(detail, "weeklyResetInLessThanOneHour",
            ("weeklyResetInDays", "天"), ("weeklyResetInHours", "小时")),
        "five_hour_limit": points(&detail["window5hLimit"]),
        "five_hour_left": points(&detail["window5hRemain"]),
        "five_hour_inactive": detail["window5hLimit"].is_null(),
        "five_hour_reset": countdown(detail, "window5hResetInLessThanOneMinute",
            ("window5hResetInHours", "小时"), ("window5hResetInMinutes", "分钟")),
    });
    Ok((weekly, windows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_windows_and_no_secret_in_snapshot() {
        let (pack, windows) = snapshot(&json!({"errorCode":"0","result":{
            "apiKey":"private-sentinel","periodEnd":"2027-01-01 23:59:59",
            "weeklyPointsTotal":"2500","weeklyPointsRemain":0,"weeklyResetInLessThanOneHour":true,
            "window5hLimit":500,"window5hRemain":12,"window5hResetInHours":2,
            "window5hResetInMinutes":4
        }}))
        .unwrap();
        assert_eq!(pack["total"], 2500.0);
        assert_eq!(pack["left"], 0.0);
        assert_eq!(pack["expires_on"], "2027-01-01 23:59");
        assert_eq!(windows["weekly_reset"], "不到 1 小时");
        assert_eq!(windows["five_hour_reset"], "2 小时 4 分钟");
        assert_eq!(windows["five_hour_left"], 12.0);
        assert!(!json!([pack, windows])
            .to_string()
            .contains("private-sentinel"));
    }

    #[test]
    fn gifts_keep_model_units_and_do_not_add_to_weekly_points() {
        let (week, windows) = snapshot(&json!({"errorCode":"0","result":{
            "weeklyPointsTotal":"2500","weeklyPointsRemain":"2486.16",
            "giftQuotas":[
                {"modelId":"u2-radimed","unit":"TOKEN","totalAmount":"475000","remainAmount":"474954","apiKey":"private-sentinel"},
                {"modelId":"u2-asr","unit":"DURATION","totalAmount":"8","remainAmount":"7.99","displayAmount":"8","displayUnit":"小时"},
                {"modelId":"u2-tts","unit":"CHAR","totalAmount":40000,"remainAmount":0},
                {"modelId":"u2-ocr","unit":"TOKEN","totalAmount":7375000,"remainAmount":7375000},
                {"modelId":"u2-ocr-med","unit":"TOKEN","totalAmount":7375000},
                {"unit":"TOKEN","remainAmount":7}
            ]
        }})).unwrap();
        let gifts = windows["gifts"].as_array().unwrap();
        assert_eq!(gifts.len(), 5);
        assert_eq!(gifts[0]["left"], 474954.0);
        assert_eq!(gifts[1]["display_left"], "8");
        assert_eq!(gifts[1]["unit"], "小时");
        assert_eq!(gifts[2]["unit"], "字");
        assert_eq!(gifts[2]["left"], 0.0);
        assert!(gifts[4]["left"].is_null());
        assert_eq!(week["left"], 2486.16);
        assert!(!windows.to_string().contains("private-sentinel"));
    }

    #[test]
    fn only_valid_subscriptions_produce_balances() {
        for invalid in [
            json!({"errorCode":"1","result":{}}),
            json!({"errorCode":"0","result":null}),
            json!({"errorCode":0,"result":{"weeklyPointsTotal":2500}}),
        ] {
            assert!(snapshot(&invalid).is_err());
        }
        let (pack, windows) = snapshot(&json!({"code":"1010000","result":{
            "weeklyPointsTotal":2500,"weeklyPointsUsed":100,"window5hLimit":null,
            "pointsAvailable":false,"status":"BANNED"
        }}))
        .unwrap();
        assert_eq!(pack["left"], 2400.0);
        assert_eq!(windows["five_hour_inactive"], true);
        assert_eq!(windows["points_available"], false);
        assert_eq!(windows["status"], "BANNED");
        assert!(windows["weekly_reset"].is_null());
        assert_eq!(pack["expires_on"], "");
    }
}
