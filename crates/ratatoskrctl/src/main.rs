//! `ratatoskrctl`: the command line, and the daemon when started as
//! `ratatoskrd` or with `daemon`.

mod lucky;
mod rpc;
mod ssh;
mod status;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ratatoskr_core::config::{self, Config};
use ratatoskr_core::ctl::{self, CallError, Request};
use ratatoskr_core::paths::Paths;
use ratatoskr_core::{daemon, diag, fw, router};
use ratatoskr_sys::{Runner, SystemRunner};

use rpc::Fail;

/// Lets `packaging/build.sh` read the version of a binary it cannot run.
#[used]
static VERSION_TAG: &str = concat!("ratatoskr-version=", env!("CARGO_PKG_VERSION"), ";");

const USAGE: &str = "用法：ratatoskrctl <命令>

  status [--json]            守护进程和规则状态
  ping [--json]              守护进程是否在运行（退出码 0 运行、3 未运行、4 启动或停止中、5 忙、1 无法确认）
  reload                     重新加载配置
  probe <规则>               立即重新探测
  resync <规则>              用当前映射重新执行流程
  fw-apply                   重新应用 DNAT（start_nat 调用）
  fw-clear                   删除 DNAT 链
  prune-rpc                  删除遗留的界面请求文件
  config-snapshot <目录>     （安装程序用）在配置锁内备份配置
  config-restore <目录> [--migrated-by <令牌>]  （安装程序用）回滚配置；退出码 2 表示两份都已保留
  doctor [--json]            检查路由器环境
  nat-check [tcp|udp] [端口] [--json]  检测 NAT 类型
  test-step <规则> <步骤>    由守护进程用当前映射执行一个步骤（只执行一次）
  ssh-keygen                 生成或显示 SSH 公钥
  ssh-import <文件>          导入已有私钥
  ssh-trust <用户@主机> [端口] [--fingerprint SHA256:…]  记录主机密钥并验证登录
  import-lucky --url <地址> | --file <JSON>  导入 Lucky 规则（停用状态）
  logs [行数]                最近的日志
  daemon                     运行守护进程
  stop                       停止守护进程（DNAT 保留）
  version";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().collect();
    let argv0 = if args.is_empty() { String::new() } else { args.remove(0) };
    let paths = Paths::from_env();
    let as_daemon = Path::new(&argv0).file_name().is_some_and(|n| n == "ratatoskrd");
    if !as_daemon && args.first().is_some_and(|a| a == "ping") {
        return ping(&paths, args.iter().any(|a| a == "--json"));
    }
    if !as_daemon && args.first().is_some_and(|a| a == "config-restore") {
        return config_restore(&paths, args.get(1..).unwrap_or_default());
    }
    let result = if as_daemon {
        run_daemon(paths)
    } else {
        dispatch(&paths, &args)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ratatoskrctl: {e}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(paths: &Paths, args: &[String]) -> Result<(), String> {
    let cmd = args.first().map_or("", String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    let json = rest.iter().any(|a| a == "--json");
    let arg = |i: usize, what: &str| rest.get(i).map(String::as_str).ok_or_else(|| format!("缺少{what}"));
    match cmd {
        "daemon" => run_daemon(paths.clone()),
        "status" => status::print(paths, json),
        "reload" => call(paths, Request::Reload)
            .map(|_| println!("已重新加载"))
            .map_err(String::from),
        "probe" => call(
            paths,
            Request::Probe {
                rule: arg(0, "规则")?.into(),
            },
        )
        .map(|_| println!("已请求重新探测"))
        .map_err(String::from),
        "resync" => call(
            paths,
            Request::Resync {
                rule: arg(0, "规则")?.into(),
            },
        )
        .map(|_| println!("已加入执行队列"))
        .map_err(String::from),
        "fw-apply" => fw_apply(paths),
        "fw-clear" => fw_clear(paths),
        "config-snapshot" => {
            let token = std::env::var("RATATOSKR_LOCK_TOKEN").unwrap_or_default();
            ratatoskr_core::maint::snapshot_config(paths, Path::new(arg(0, "备份目录")?), &token)
        }
        "prune-rpc" => {
            println!("已删除 {} 个遗留请求文件", ratatoskr_core::maint::prune_rpc(paths));
            Ok(())
        }
        "doctor" => doctor(paths, json),
        "nat-check" => nat_check(paths, rest, json),
        "test-step" => test_step(paths, arg(0, "规则")?, arg(1, "步骤")?),
        "ssh-keygen" => ssh::keygen(&SystemRunner, paths, rest.iter().any(|a| a == "--force")).map(|k| println!("{k}")),
        "ssh-import" => {
            let file = arg(0, "密钥文件")?;
            let meta = std::fs::metadata(file).map_err(|e| format!("读取 {file}：{e}"))?;
            if meta.len() > ssh::KEY_LIMIT as u64 {
                return Err(format!("密钥文件超过 {} 字节", ssh::KEY_LIMIT));
            }
            let data = std::fs::read(file).map_err(|e| format!("读取 {file}：{e}"))?;
            ssh::import(&SystemRunner, paths, &data).map(|k| println!("{k}"))
        }
        "ssh-trust" => ssh::cli(&SystemRunner, paths, rest),
        "stop" => stop(paths),
        "import-lucky" => lucky::cli(paths, rest),
        "ui-rpc" => rpc::run(paths, rest),
        "logs" => {
            let n = rest.first().and_then(|n| n.parse().ok()).unwrap_or(100);
            for line in ratatoskr_core::log::tail(&paths.log(), n) {
                println!("{line}");
            }
            Ok(())
        }
        "version" | "--version" | "-V" => {
            println!("ratatoskrctl {} ({})", ratatoskr_core::VERSION, ratatoskr_core::COMMIT);
            Ok(())
        }
        "" | "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("未知命令 {other}\n{USAGE}")),
    }
}

fn runner() -> Arc<dyn Runner> {
    Arc::new(SystemRunner)
}

fn call(paths: &Paths, req: Request) -> Result<Option<serde_json::Value>, CallError> {
    ctl::call(paths, &req, Duration::from_secs(30))
}

/// `ping`: a cheap health check for scripts. Exit 0: running; 3: not
/// running; 4: starting or stopping; 5: busy (every connection slot is
/// taken; the daemon lives); 1: cannot tell (permission, timeout, a socket
/// nobody answers on while the process lives).
fn ping(paths: &Paths, json: bool) -> ExitCode {
    let (code, value, text) = match ctl::call(paths, &Request::Ping, Duration::from_secs(5)) {
        Ok(Some(d)) => {
            let phase = d["phase"].as_str().unwrap_or("").to_owned();
            let code = if phase == "running" { 0 } else { 4 };
            let text = format!("守护进程 {phase}（pid {}）", d["pid"]);
            let mut v = d;
            v["running"] = (code == 0).into();
            (code, v, text)
        }
        Ok(None) => (
            1,
            serde_json::json!({"running": null, "code": "protocol"}),
            "守护进程返回了空响应".into(),
        ),
        Err(e) if e.not_running() => (
            3,
            serde_json::json!({"running": false, "code": e.code()}),
            e.to_string(),
        ),
        Err(e) if e.code() == "busy" => (5, serde_json::json!({"running": true, "code": "busy"}), e.to_string()),
        Err(e) => (
            1,
            serde_json::json!({"running": null, "code": e.code(), "error": e.to_string()}),
            e.to_string(),
        ),
    };
    if json {
        println!("{value}");
    } else {
        println!("{text}");
    }
    ExitCode::from(code)
}

/// `config-restore <dir> [--migrated-by <token>]`: the rollback of an
/// install's config (see [`ratatoskr_core::maint::restore_config`]); the
/// lock token comes from `RATATOSKR_LOCK_TOKEN`, the conversion's token is
/// the same unless given. Exit 0: the config is the snapshot's again; 2: a
/// later write stays and the snapshot is kept beside it; 1: failed.
fn config_restore(paths: &Paths, rest: &[String]) -> ExitCode {
    use ratatoskr_core::maint::{Restored, restore_config};
    let token = std::env::var("RATATOSKR_LOCK_TOKEN").unwrap_or_default();
    let (dir, migrate) = match rest {
        [dir] => (dir, token.as_str()),
        [dir, flag, by] if flag == "--migrated-by" => (dir, by.as_str()),
        _ => {
            eprintln!("ratatoskrctl: 用法：config-restore <目录> [--migrated-by <令牌>]");
            return ExitCode::FAILURE;
        }
    };
    match restore_config(paths, Path::new(dir), &token, migrate) {
        Ok(Restored::Unchanged) => {
            println!("配置文件没有变化");
            ExitCode::SUCCESS
        }
        Ok(Restored::Restored) => {
            println!("已恢复安装前的配置文件");
            ExitCode::SUCCESS
        }
        Ok(Restored::Kept(kept)) => {
            match kept {
                Some(p) => println!(
                    "配置文件在安装期间被其他程序修改，已保留修改后的文件，安装前的配置另存为 {}",
                    p.display()
                ),
                None => println!("配置文件在安装期间被其他程序创建，已保留"),
            }
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("ratatoskrctl: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_daemon(paths: Paths) -> Result<(), String> {
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    ratatoskr_core::log::init(&paths.log());
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(sig, Arc::clone(&stop)).map_err(|e| format!("信号：{e}"))?;
    }
    daemon::run(paths, runner(), stop)
}

/// Asks the daemon to stop and waits up to 20 seconds for it to exit.
fn stop(paths: &Paths) -> Result<(), String> {
    match call(paths, Request::Stop) {
        Err(e) if e.not_running() => {
            println!("守护进程未运行");
            return Ok(());
        }
        other => other.map(|_| ())?,
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while paths.socket().exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    if paths.socket().exists() {
        return Err("守护进程未在 20 秒内退出".into());
    }
    println!("守护进程已停止");
    Ok(())
}

/// Asks the daemon. Only when no daemon runs (not when it does not
/// answer) applies the plan from the saved files, with the checks of a
/// start (see [`daemon::apply_offline`]).
fn fw_apply(paths: &Paths) -> Result<(), String> {
    match call(paths, Request::FwApply) {
        Ok(_) => {
            println!("DNAT 已应用");
            return Ok(());
        }
        Err(e) if !e.not_running() => return Err(e.into()),
        Err(_) => {}
    }
    let (written, skipped) = daemon::apply_offline(runner().as_ref(), paths)?;
    println!("DNAT 已应用（{written} 条转发，守护进程未运行）");
    for s in &skipped {
        println!("未应用 {s}");
    }
    Ok(())
}

fn fw_clear(paths: &Paths) -> Result<(), String> {
    let _guard = ratatoskr_sys::lock::acquire(&paths.fw_lock(), Duration::from_secs(10))
        .map_err(|e| format!("防火墙锁：{e}"))?;
    fw::clear(runner().as_ref())?;
    println!("DNAT 链已删除");
    Ok(())
}

fn doctor(paths: &Paths, json: bool) -> Result<(), String> {
    let checks = diag::doctor(runner().as_ref(), paths, rpc::running(paths));
    if json {
        println!("{}", serde_json::to_string(&checks).map_err(|e| e.to_string())?);
        return Ok(());
    }
    for c in &checks {
        let mark = match c.level {
            "ok" => "✓",
            "warn" => "!",
            _ => "✗",
        };
        println!("{mark} {:<8} {}", c.name, c.detail);
    }
    if checks.iter().any(|c| c.level == "error") {
        Err("有检查未通过".into())
    } else {
        Ok(())
    }
}

fn nat_check(paths: &Paths, rest: &[String], json: bool) -> Result<(), String> {
    let mut proto = config::Proto::Udp;
    let mut port = 0;
    for a in rest {
        match a.as_str() {
            "tcp" => proto = config::Proto::Tcp,
            "udp" => proto = config::Proto::Udp,
            "--json" => {}
            p => port = p.parse().map_err(|_| format!("未知参数 {p}"))?,
        }
    }
    let cfg = Config::load(&paths.config())?;
    let wan = router::wan_interface(runner().as_ref(), &cfg.general.wan_interface)
        .map_err(|e| format!("无法读取 WAN 接口：{e}"))?;
    let device = (!wan.is_empty()).then_some(wan);
    let rep = diag::nat_check(proto, device, port, &cfg.general.stun_servers, Duration::from_secs(3));
    if json {
        println!("{}", serde_json::to_string(&rep).map_err(|e| e.to_string())?);
        return Ok(());
    }
    println!("{} 本地端口 {}", rep.proto, rep.local_port);
    for (server, answer) in &rep.answers {
        println!("  {server:<32} {answer}");
    }
    println!("{}", rep.summary);
    Ok(())
}

fn test_step(paths: &Paths, rule_id: &str, step_id: &str) -> Result<(), String> {
    // The command line confirms the file as it is now.
    let saved = ratatoskr_sys::fsx::read_optional(&paths.config()).map_err(|e| format!("读取配置文件：{e}"))?;
    let sha = saved.as_deref().map(config::sha256_hex).unwrap_or_default();
    let result = run_test_step(paths, rule_id, step_id, sha).map_err(|f| f.message)?;
    println!("{}", serde_json::to_string(&result).map_err(|e| e.to_string())?);
    if result.ok() { Ok(()) } else { Err(result.message) }
}

/// Runs one saved step once as a test, for the page and the command line
/// alike. The daemon runs it on the rule's worker, between runs of the
/// pipeline and with the mapping its session holds (see
/// [`ratatoskr_core::pipeline::test_step`]); it refuses unless both its
/// config and the saved file are the one of SHA-256 `sha`, the file the
/// caller confirmed.
pub(crate) fn run_test_step(
    paths: &Paths,
    rule_id: &str,
    step_id: &str,
    sha: String,
) -> Result<ratatoskr_core::state::StepResult, Fail> {
    let req = Request::TestStep {
        rule: rule_id.to_owned(),
        step: step_id.to_owned(),
        config_sha: sha,
    };
    let reply = match ctl::call(paths, &req, TEST_STEP_WAIT) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) if e.not_running() => {
            return Err(Fail::new("not_running", "守护进程未运行，不能测试步骤"));
        }
        Err(e) => return Err(e.into()),
    };
    serde_json::from_value(reply["result"].clone()).map_err(|e| Fail::new("protocol", format!("测试结果无法解析：{e}")))
}

/// How long a step test may take: the daemon's own limit and a margin.
const TEST_STEP_WAIT: Duration = Duration::from_secs(930);
