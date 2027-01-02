use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

fn socket_path() -> PathBuf {
    std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
        .join("notion-river.sock")
}

fn usage() {
    eprintln!(
        "usage:\n  notion-ctl list-windows\n  notion-ctl list-workspaces\n  notion-ctl subscribe-workspaces\n  notion-ctl subscribe-workspace <name>\n  notion-ctl subscribe-output <output-name>\n  notion-ctl subscribe-modifiers <modifiers>\n  notion-ctl focus-window <id>\n  notion-ctl focus-window-by-identifier <identifier>\n  notion-ctl switch-workspace <name>\n  notion-ctl move-workspace [workspace] <output>\n  notion-ctl bind <app_id> <workspace> <frame_index> [WxH]\n  notion-ctl unbind <app_id>\n  notion-ctl set-fixed-dimensions <app_id> <WxH|clear>\n  notion-ctl save-monitors\n  notion-ctl forget-monitors\n  notion-ctl toggle-floating-split\n  notion-ctl set-log-level <error|warn|info|debug|trace>\n  notion-ctl get-log-level"
    );
}

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        usage();
        std::process::exit(2);
    }

    if args.iter().any(|a| a.contains('\n') || a.contains('\r')) {
        eprintln!("ERR arguments must not contain newlines");
        std::process::exit(2);
    }

    if args.len() == 1 && matches!(args[0].as_str(), "-h" | "--help" | "help") {
        usage();
        return;
    }
    if args.len() == 1 && matches!(args[0].as_str(), "-V" | "--version") {
        println!("notion-ctl {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    let is_subscribe = args[0] == "subscribe-workspaces"
        || args[0] == "subscribe-workspace"
        || args[0] == "subscribe-output"
        || args[0] == "subscribe-modifiers";

    let cmd = match args[0].as_str() {
        "list-windows"
        | "list-workspaces"
        | "subscribe-workspaces"
        | "save-monitors"
        | "forget-monitors"
        | "toggle-floating-split"
        | "get-log-level" => {
            if args.len() != 1 {
                usage();
                std::process::exit(2);
            }
            args[0].clone()
        }
        "subscribe-workspace" => {
            if args.len() < 2 {
                usage();
                std::process::exit(2);
            }
            format!("subscribe-workspace {}", args[1..].join(" "))
        }
        "subscribe-output" => {
            if args.len() < 2 {
                usage();
                std::process::exit(2);
            }
            format!("subscribe-output {}", args[1..].join(" "))
        }
        "subscribe-modifiers" => {
            if args.len() != 2 {
                usage();
                std::process::exit(2);
            }
            format!("subscribe-modifiers {}", args[1])
        }
        "focus-window" => {
            if args.len() != 2 {
                usage();
                std::process::exit(2);
            }
            format!("focus-window {}", args[1])
        }
        "focus-window-by-identifier" => {
            if args.len() != 2 {
                usage();
                std::process::exit(2);
            }
            format!("focus-window-by-identifier {}", args[1])
        }
        "switch-workspace" => {
            if args.len() < 2 {
                usage();
                std::process::exit(2);
            }
            format!("switch-workspace {}", args[1..].join(" "))
        }
        "move-workspace" => {
            if args.len() < 2 {
                usage();
                std::process::exit(2);
            }
            format!("move-workspace {}", args[1..].join(" "))
        }
        "set-fixed-dimensions" => {
            if args.len() != 3 {
                usage();
                std::process::exit(2);
            }
            format!("set-fixed-dimensions {} {}", args[1], args[2])
        }
        "bind" => {
            if args.len() != 4 && args.len() != 5 {
                usage();
                std::process::exit(2);
            }
            let mut cmd = format!("bind {} {} {}", args[1], args[2], args[3]);
            if args.len() == 5 {
                cmd.push_str(&format!(" {}", args[4]));
            }
            cmd
        }
        "unbind" => {
            if args.len() != 2 {
                usage();
                std::process::exit(2);
            }
            format!("unbind {}", args[1])
        }
        "set-log-level" => {
            if args.len() != 2 {
                usage();
                std::process::exit(2);
            }
            format!("set-log-level {}", args[1])
        }
        _ => {
            usage();
            std::process::exit(2);
        }
    };

    let path = socket_path();
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to connect to {}: {e}", path.display());
            if e.kind() == std::io::ErrorKind::ConnectionRefused && path.exists() {
                eprintln!(
                    "the socket file exists but has no listener; a second notion-river instance may have replaced it"
                );
                eprintln!("check for orphaned init loops with: pgrep -af 'river|notion-river'");
            }
            std::process::exit(1);
        }
    };

    // Send command with newline (required for subscribe, backwards compatible for others).
    if let Err(e) = stream.write_all(format!("{cmd}\n").as_bytes()) {
        eprintln!("failed to write command: {e}");
        std::process::exit(1);
    }

    let mut stdout = std::io::stdout().lock();
    if is_subscribe {
        // Streaming mode: read and print lines as they arrive. An ERR reply
        // on the first line is a subscription failure, not an event.
        let reader = BufReader::new(stream);
        let mut first = true;
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if first {
                        first = false;
                        if is_subscribe_error(&line) {
                            eprintln!("{line}");
                            std::process::exit(1);
                        }
                    }
                    if writeln!(stdout, "{line}").is_err() || stdout.flush().is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    } else {
        // Legacy one-shot mode.
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut response = String::new();
        match stream.read_to_string(&mut response) {
            Ok(_) => {
                if response.is_empty() {
                    eprintln!("empty response from notion-river");
                    std::process::exit(1);
                }
                let _ = stdout.write_all(response.as_bytes());
                let _ = stdout.flush();
                if response.starts_with("ERR ") {
                    std::process::exit(1);
                }
            }
            Err(e) => {
                eprintln!("failed to read response: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn is_subscribe_error(line: &str) -> bool {
    line.trim_start().starts_with("ERR ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscribe_error_lines_are_detected() {
        assert!(is_subscribe_error("ERR unknown modifier 'hyper'"));
        assert!(is_subscribe_error("  ERR missing modifier name"));
        assert!(!is_subscribe_error("{\"state\":\"pressed\"}"));
        assert!(!is_subscribe_error("ERR"));
    }
}
