//! `status`: the daemon's snapshot, or what the saved state says when it
//! is not running.

use std::time::Duration;

use serde_json::Value;

use ratatoskr_core::ctl::{self, Request};
use ratatoskr_core::paths::Paths;
use ratatoskr_core::time;

pub fn print(paths: &Paths, json: bool) -> Result<(), String> {
    let snapshot = match ctl::call(paths, &Request::Status, Duration::from_secs(5)) {
        Ok(Some(v)) => v,
        Ok(None) => return Err("守护进程返回了空状态".into()),
        Err(e) if json && e.not_running() => {
            println!("{{\"running\":false}}");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    if json {
        println!("{snapshot}");
        return Ok(());
    }
    let s = |v: &Value| v.as_str().unwrap_or("").to_owned();
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let up = n(&snapshot["now"]).saturating_sub(n(&snapshot["started"]));
    println!(
        "ratatoskr {} · pid {} · 已运行 {} · WAN {} · 时间{}",
        s(&snapshot["version"]),
        n(&snapshot["pid"]),
        human_duration(up),
        s(&snapshot["wan"]),
        if snapshot["clock"].as_bool() == Some(true) {
            "已同步"
        } else {
            "未同步"
        }
    );
    let fw = &snapshot["fw"];
    let fw_text = if fw["ok"].as_bool() == Some(true) {
        "正常".to_owned()
    } else {
        format!("异常：{}", s(&fw["message"]))
    };
    println!("DNAT {fw_text}，{} 条转发", n(&fw["forwards"]));
    for r in snapshot["rules"].as_array().into_iter().flatten() {
        print_rule(r);
    }
    Ok(())
}

fn print_rule(r: &Value) {
    let s = |v: &Value| v.as_str().unwrap_or("").to_owned();
    let mut line = format!("{:<12} {} {:<5}", s(&r["id"]), s(&r["proto"]), r["local_port"]);
    if r["enabled"].as_bool() != Some(true) {
        println!("{line} 已停用");
        return;
    }
    let mapped = if r["mapped"].is_null() {
        "—".to_owned()
    } else {
        s(&r["mapped"])
    };
    line.push_str(&format!(" {mapped:<21} {}", s(&r["phase"])));
    if !r["dnat"].is_null() {
        line.push_str(&format!(" DNAT→{}", s(&r["dnat"])));
        if r["target_ok"].as_bool() == Some(false) {
            line.push_str("（目标无响应）");
        }
    }
    if r["busy"].as_bool() == Some(true) {
        line.push_str(" 执行中");
    }
    println!("{line}");
    for key in ["error", "keepalive"] {
        let text = s(&r[key]);
        if !text.is_empty() {
            println!("{:<12} {text}", "");
        }
    }
    let ev = &r["last_event"];
    if !ev.is_null() {
        let when = time::rfc3339(ev["time"].as_u64().unwrap_or(0));
        let ok = if ev["ok"].as_bool() == Some(true) {
            "成功"
        } else {
            "未全部成功"
        };
        println!("{:<12} 最近事件 {} {when} {ok}", "", s(&ev["kind"]));
    }
}

fn human_duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} 秒"),
        60..3600 => format!("{} 分钟", secs / 60),
        3600..86_400 => format!("{} 小时", secs / 3600),
        _ => format!("{} 天", secs / 86_400),
    }
}
