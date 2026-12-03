//! `ratatoskrctl`: the command line, and the daemon when started as
//! `ratatoskrd` or with `daemon`.

mod lucky;
mod rpc;
mod ssh;
mod status;

use std::net::SocketAddrV4;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ratatoskr_core::actions::{Event, Exec, Http};
use ratatoskr_core::config::{self, Config};
use ratatoskr_core::ctl::{self, Request};
use ratatoskr_core::paths::Paths;
use ratatoskr_core::state::State;
use ratatoskr_core::{daemon, diag, fw, notice, router, time};
use ratatoskr_sys::{Runner, SystemRunner};

const USAGE: &str = "用法：ratatoskrctl <命令>

  status [--json]            守护进程和规则状态
  reload                     重新加载配置
  probe <规则>               立即重新探测
  resync <规则>              用当前映射重新执行流程
  fw-apply                   重新应用 DNAT（start_nat 调用）
  fw-clear                   删除 DNAT 链
  doctor [--json]            检查路由器环境
  nat-check [tcp|udp] [端口] [--json]  检测 NAT 类型
  test-step <规则> <步骤>    用当前映射执行一个步骤
  ssh-keygen                 生成或显示 SSH 公钥
  ssh-import <文件>          导入已有私钥
  ssh-trust <用户@主机> [端口]  记录主机密钥并验证登录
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
        "reload" => call(paths, Request::Reload).map(|_| println!("已重新加载")),
        "probe" => call(
            paths,
            Request::Probe {
                rule: arg(0, "规则")?.into(),
            },
        )
        .map(|_| println!("已请求重新探测")),
        "resync" => call(
            paths,
            Request::Resync {
                rule: arg(0, "规则")?.into(),
            },
        )
        .map(|_| println!("已加入执行队列")),
        "fw-apply" => fw_apply(paths),
        "fw-clear" => fw_clear(paths),
        "doctor" => doctor(paths, json),
        "nat-check" => nat_check(paths, rest, json),
        "test-step" => test_step(paths, arg(0, "规则")?, arg(1, "步骤")?),
        "ssh-keygen" => ssh::keygen(paths, rest.iter().any(|a| a == "--force")).map(|k| println!("{k}")),
        "ssh-import" => {
            let file = arg(0, "密钥文件")?;
            let data = std::fs::read(file).map_err(|e| format!("读取 {file}：{e}"))?;
            ssh::import(paths, &data).map(|k| println!("{k}"))
        }
        "ssh-trust" => ssh::trust(paths, arg(0, "用户@主机")?, rest.get(1).map(String::as_str)).map(|lines| {
            for l in lines {
                println!("{l}");
            }
        }),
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

fn call(paths: &Paths, req: Request) -> Result<Option<serde_json::Value>, String> {
    ctl::call(paths, &req, Duration::from_secs(30))
}

fn run_daemon(paths: Paths) -> Result<(), String> {
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT] {
        signal_hook::flag::register(sig, Arc::clone(&stop)).map_err(|e| format!("信号：{e}"))?;
    }
    daemon::run(paths, runner(), stop)
}

/// Asks the daemon to stop and waits up to 15 seconds for it to exit.
fn stop(paths: &Paths) -> Result<(), String> {
    match call(paths, Request::Stop) {
        Err(e) if e == "守护进程未运行" => {
            println!("守护进程未运行");
            return Ok(());
        }
        other => other.map(|_| ())?,
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while paths.socket().exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    if paths.socket().exists() {
        return Err("守护进程未在 15 秒内退出".into());
    }
    println!("守护进程已停止");
    Ok(())
}

/// Asks the daemon; without one, applies the plan from the saved files.
fn fw_apply(paths: &Paths) -> Result<(), String> {
    match call(paths, Request::FwApply) {
        Ok(_) => {
            println!("DNAT 已应用");
            return Ok(());
        }
        Err(e) if e != "守护进程未运行" => return Err(e),
        Err(_) => {}
    }
    let cfg = Config::load(&paths.config())?;
    let r = runner();
    let wan = router::wan_interface(r.as_ref(), &cfg.general.wan_interface);
    let plan = daemon::plan(&cfg, &State::load(&paths.state()), &wan);
    daemon::apply_plan(r.as_ref(), paths, &plan)?;
    println!("DNAT 已应用（{} 条转发，守护进程未运行）", plan.forwards.len());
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
    let running = call(paths, Request::Status).is_ok();
    let checks = diag::doctor(runner().as_ref(), paths, running);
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
    let proto = if rest.iter().any(|a| a == "tcp") {
        config::Proto::Tcp
    } else {
        config::Proto::Udp
    };
    let port = rest.iter().find_map(|a| a.parse::<u16>().ok()).unwrap_or(0);
    let cfg = Config::load(&paths.config())?;
    let wan = router::wan_interface(runner().as_ref(), &cfg.general.wan_interface);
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
    let result = run_test_step(paths, rule_id, step_id)?;
    println!("{}", serde_json::to_string(&result).map_err(|e| e.to_string())?);
    if result.ok() { Ok(()) } else { Err(result.message) }
}

/// Runs one saved step once, with the rule's current mapping.
pub(crate) fn run_test_step(
    paths: &Paths,
    rule_id: &str,
    step_id: &str,
) -> Result<ratatoskr_core::state::StepResult, String> {
    let cfg = Config::load(&paths.config())?;
    let rule = cfg.rule(rule_id).ok_or("规则不存在")?;
    let step = rule.steps.iter().find(|a| a.id == step_id).ok_or("步骤不存在")?;
    let st = State::load(&paths.state());
    let rs = st.rules.get(rule_id);
    let addr = rs
        .and_then(|s| s.mapped)
        .unwrap_or(SocketAddrV4::new([0, 0, 0, 0].into(), 0));
    let ev = Event {
        rule: rule.id.clone(),
        name: rule.display_name().to_owned(),
        proto: rule.proto,
        local_port: rule.local_port,
        kind: "test".into(),
        addr,
        old: rs.and_then(|s| s.history.get(1)).map(|m| m.addr),
        target: daemon::target_of(rule, rs),
        time: time::now(),
    };
    let r = runner();
    let http = Http::new();
    let exec = Exec {
        http: &http,
        runner: r.as_ref(),
        paths,
        cfg: &cfg,
        secrets: config::secret_values(&cfg),
        paused: st.paused(),
    };
    let x = notice::Extra {
        headline: notice::headline("test"),
        ..notice::Extra::default()
    };
    let vars = notice::vars(&ev, rule, &x);
    let mut quick = step.clone();
    quick.retries = 0;
    Ok(exec.run(&quick, &ev, Some(&vars), &|| false))
}
