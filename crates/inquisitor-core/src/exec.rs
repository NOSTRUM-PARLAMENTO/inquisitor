use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExecResult {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ExecOptions<'a> {
    pub cwd: &'a Path,
    pub input: Option<&'a str>,
    pub timeout_ms: Option<u64>,
    pub shell: bool,
    pub envs: &'a [(&'a str, &'a str)],
}

impl<'a> ExecOptions<'a> {
    pub fn new(cwd: &'a Path) -> Self {
        Self {
            cwd,
            input: None,
            timeout_ms: None,
            shell: false,
            envs: &[],
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommandError {
    pub command: String,
    pub result: ExecResult,
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = if !self.result.stderr.trim().is_empty() {
            self.result.stderr.trim()
        } else {
            self.result.stdout.trim()
        };
        write!(
            f,
            "`{}` terminó con código {}: {detail}",
            self.command, self.result.code
        )
    }
}

impl std::error::Error for CommandError {}

pub fn exec(command: &str, args: &[&str], options: ExecOptions<'_>) -> ExecResult {
    let mut cmd = if options.shell {
        build_shell_command(command)
    } else {
        // En Windows, `Command::new` solo prueba `.exe`; `find_program` respeta `PATHEXT` (`gh.cmd`, `npm.cmd`).
        let program = if cfg!(windows) {
            find_program(command).unwrap_or_else(|| PathBuf::from(command))
        } else {
            PathBuf::from(command)
        };
        let mut direct = Command::new(program);
        direct.args(args);
        direct
    };

    cmd.current_dir(options.cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for (key, value) in options.envs {
        cmd.env(key, value);
    }
    cmd.env_remove("ANTHROPIC_API_KEY");

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            return ExecResult {
                code: 127,
                stdout: String::new(),
                stderr: error.to_string(),
                timed_out: false,
            };
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        if let Some(input) = options.input {
            let bytes = input.as_bytes().to_vec();
            thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            });
        }
    }

    let stdout_handle = child.stdout.take().map(spawn_reader);
    let stderr_handle = child.stderr.take().map(spawn_reader);

    let (code, timed_out) = wait_with_timeout(&mut child, options.timeout_ms);
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    ExecResult {
        code,
        stdout,
        stderr,
        timed_out,
    }
}

/// Busca un programa sin ruta en el `PATH`. En Windows prueba cada extensión de `PATHEXT`, en orden, por directorio.
pub fn find_program(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) && Path::new(name).extension().is_none() {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        pathext
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| format!("{name}{}", ext.to_ascii_lowercase()))
            .collect()
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(&path_var)
        .flat_map(|dir| names.iter().map(move |candidate| dir.join(candidate)))
        .find(|candidate| candidate.is_file())
}

fn build_shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd.exe");
        cmd.raw_arg(format!("/d /s /c \"{command}\""));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

fn spawn_reader(mut pipe: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn wait_with_timeout(child: &mut std::process::Child, timeout_ms: Option<u64>) -> (i32, bool) {
    let Some(limit_ms) = timeout_ms else {
        return match child.wait() {
            Ok(status) => (status.code().unwrap_or(1), false),
            Err(_) => (1, false),
        };
    };

    let deadline = Instant::now() + Duration::from_millis(limit_ms);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return (status.code().unwrap_or(1), false),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_tree(child);
                    let status = child.wait().ok();
                    return (status.and_then(|s| s.code()).unwrap_or(1), true);
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return (1, false),
        }
    }
}

/// `child.kill()` no termina los procesos hijos de `npm test` o `cargo test` en Windows.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let mut killer = Command::new("taskkill");
        killer
            .args(["/pid", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = killer.status();
    }
    let _ = child.kill();
}

const GIT_BASE_ARGS: [&str; 2] = ["-c", "core.quotepath=false"];

pub fn git(cwd: &Path, args: &[&str], input: Option<&str>) -> Result<String, CommandError> {
    git_with_env(cwd, args, input, &[])
}

pub fn git_with_env(
    cwd: &Path,
    args: &[&str],
    input: Option<&str>,
    envs: &[(&str, &str)],
) -> Result<String, CommandError> {
    let mut full_args = Vec::with_capacity(GIT_BASE_ARGS.len() + args.len());
    full_args.extend_from_slice(&GIT_BASE_ARGS);
    full_args.extend_from_slice(args);

    let result = exec(
        "git",
        &full_args,
        ExecOptions {
            cwd,
            input,
            timeout_ms: None,
            shell: false,
            envs,
        },
    );
    if result.code != 0 {
        return Err(CommandError {
            command: format!("git {}", args.join(" ")),
            result,
        });
    }
    Ok(result.stdout)
}

pub fn try_git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut full_args = Vec::with_capacity(GIT_BASE_ARGS.len() + args.len());
    full_args.extend_from_slice(&GIT_BASE_ARGS);
    full_args.extend_from_slice(args);

    let result = exec("git", &full_args, ExecOptions::new(cwd));
    (result.code == 0).then_some(result.stdout)
}

pub fn gh(cwd: &Path, args: &[&str], input: Option<&str>) -> Result<String, CommandError> {
    let result = exec(
        "gh",
        args,
        ExecOptions {
            cwd,
            input,
            timeout_ms: None,
            shell: false,
            envs: &[],
        },
    );
    if result.code != 0 {
        return Err(CommandError {
            command: format!("gh {}", args.join(" ")),
            result,
        });
    }
    Ok(result.stdout)
}
