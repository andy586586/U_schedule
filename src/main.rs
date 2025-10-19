// ------------------------------------------------------------
//  Import standard library modules we'll need.
// ------------------------------------------------------------

// For spawning child processes and configuring their stdio.
use std::process::{Command, Stdio};

// For measuring elapsed time (Duration) and timestamps (Instant).
use std::time::{Duration, Instant};

// For reading command-line args (env::args) and sleeping the thread.
use std::{env, thread};

// ------------------------------------------------------------
//  External crate: `nix` — gives safe wrappers around Unix syscalls
//  like kill(), signals, and PIDs.
// ------------------------------------------------------------
use nix::unistd::Pid;                      // represents a process ID (i32 wrapper)
use nix::sys::signal::{kill, Signal};      // kill() sends a signal to a process

// ------------------------------------------------------------
//  Define our own struct to represent one scheduled task.
// ------------------------------------------------------------
#[derive(Debug)] // auto-implements a pretty printer so we can `println!("{:?}", task)`
struct Task {
    cmd: String,   // command line to run (e.g., "yes > /dev/null")
    pid: i32,      // the leader process’s PID (also used as process group ID)
    finished: bool // whether the process has exited
}

// ------------------------------------------------------------
//  Helper function: print a usage message and exit.
//  The `-> !` return type means “this function never returns”.
// ------------------------------------------------------------
fn usage() -> ! {
    eprintln!(    // eprintln! prints to stderr (like println! but for errors)
"usched — tiny user-space round-robin process scheduler

USAGE:
  usched <timeslice_ms> -- <cmd1> --- <cmd2> --- <cmd3> ...

EXAMPLE:
  usched 200 -- 'yes > /dev/null' --- 'sha1sum /dev/zero'"
    );
    std::process::exit(1); // terminate the program with exit code 1
}

// ------------------------------------------------------------
//  Helper: spawn one command and stop it immediately.
// ------------------------------------------------------------
fn spawn_task(cmd: &str) -> std::io::Result<i32> {
    // Command::new() is roughly like subprocess.Popen() in Python.
    // It prepares a command builder.
    let mut child = Command::new("/bin/sh")
        // `arg()` appends arguments. Here we call: /bin/sh -c <cmd>
        .arg("-c")
        .arg(cmd)
        // Disable stdin/stdout/stderr so the child doesn’t spam our terminal.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // pre_exec() lets us run code *after fork but before exec*.
        // The closure must return a Result<(), std::io::Error>.
        .pre_exec(|| {
            // SAFETY: this code runs in the child process.
            // setsid() starts a new session so this process becomes
            // a group leader. That allows us to signal its group later.
            unsafe { libc::setsid(); }
            Ok(())
        })
        // Finally, spawn() actually forks and execs.
        .spawn()?; // `?` propagates errors (like `raise` in Python).

    // child.id() returns u32; convert to i32 for POSIX APIs.
    let pid = child.id() as i32;

    // Immediately send SIGSTOP to the *process group* (-pid).
    // Negative PID means “the group whose ID is pid”.
    let _ = kill(Pid::from_raw(-pid), Signal::SIGSTOP);

    // Return its pid to the caller. `Ok(pid)` is auto-wrapped by `?`.
    Ok(pid)
}

// ------------------------------------------------------------
//  Helper: check if a process is still alive.
// ------------------------------------------------------------
fn pid_group_alive(pid: i32) -> bool {
    // kill(pid, None) sends signal 0 — does not kill but checks existence.
    match kill(Pid::from_raw(pid), None) {
        Ok(_) => true,                                     // process exists
        Err(nix::errno::Errno::ESRCH) => false,            // “No such process”
        Err(_) => true,                                    // other errors: assume alive
    }
}

// ------------------------------------------------------------
//  main() — program entry point
// ------------------------------------------------------------
fn main() {
    // Collect all command-line args as Vec<String>.
    // In Python, this is like sys.argv[1:].
    let args: Vec<String> = env::args().collect();

    // We need at least: program name, slice, "--", and one command.
    if args.len() < 4 { usage(); }

    // Parse timeslice argument (args[1]) into an integer.
    // unwrap_or_else() is like try/except ValueError in Python.
    let slice_ms: u64 = args[1].parse().unwrap_or_else(|_| {
        eprintln!("Invalid timeslice");
        usage(); // exits
    });

    // The third argument must be "--".
    if args[2] != "--" { usage(); }

    // Everything after "--" are commands separated by '---'.
    let joined = args[3..].join(" "); // join the rest into one big string
    let cmds: Vec<String> = joined
        .split("---")         // split by literal ---
        .map(|s| s.trim())    // remove spaces around each
        .filter(|s| !s.is_empty()) // skip empty strings
        .map(String::from)    // convert &str → String
        .collect();           // collect iterator into Vec<String>

    if cmds.is_empty() { usage(); }

    // --------------------------------------------------------
    //  Launch all the commands and store them in a Vec<Task>.
    // --------------------------------------------------------
    let mut tasks: Vec<Task> = Vec::new();

    for c in &cmds {
        // &cmds means we borrow the list, not clone it.
        // `match` here works like Python’s try/except:
        match spawn_task(c) {
            Ok(pid) => {
                eprintln!("[+] spawned: '{}' (pgid={})", c, pid);
                // push() appends to a Vec.
                tasks.push(Task { cmd: c.clone(), pid, finished: false });
            }
            Err(e) => eprintln!("[-] failed to spawn '{}': {}", c, e),
        }
    }

    if tasks.is_empty() {
        eprintln!("Nothing to schedule.");
        return; // exit main()
    }

    // Duration object representing our slice length.
    let slice = Duration::from_millis(slice_ms);
    // Index into the vector of tasks.
    let mut idx: usize = 0;

    eprintln!("[*] scheduling {} task(s) with {} ms slices", tasks.len(), slice_ms);

    // --------------------------------------------------------
    //  The main round-robin loop:
    //
    //  while any task is not finished, cycle through them,
    //  run each for one slice, pause it, move to next.
    // --------------------------------------------------------

    // tasks.iter()  → creates an iterator over &Task references.
    // .any(|t| !t.finished) → checks “is there ANY task such that !t.finished?”
    // |t| … is a closure (lambda) taking each element.
    // Equivalent Python: any(not t.finished for t in tasks)
    while tasks.iter().any(|t| !t.finished) {
        // If we’ve gone past the last index, wrap around.
        if idx >= tasks.len() { idx = 0; }

        // Skip if finished
        if tasks[idx].finished {
            idx += 1;
            continue;
        }

        // If this process exited, mark as finished
        if !pid_group_alive(tasks[idx].pid) {
            tasks[idx].finished = true;
            eprintln!("[✓] exited: '{}'", tasks[idx].cmd);
            idx += 1;
            continue;
        }

        // ----------------------------------------------------
        //  Time-slice execution
        // ----------------------------------------------------

        // Negative PID → entire process group.
        let pg = -tasks[idx].pid;

        // Mark slice start time.
        let start = Instant::now();

        // Send SIGCONT to resume.
        let _ = kill(Pid::from_raw(pg), Signal::SIGCONT);

        // Busy-slice: sleep in small intervals until slice duration passes.
        while start.elapsed() < slice {
            thread::sleep(Duration::from_millis(5)); // short sleep
            // If process exited mid-slice, stop early
            if !pid_group_alive(tasks[idx].pid) { break; }
        }

        // Pause again if still alive.
        if pid_group_alive(tasks[idx].pid) {
            let _ = kill(Pid::from_raw(pg), Signal::SIGSTOP);
        } else {
            // Otherwise mark finished
            tasks[idx].finished = true;
            eprintln!("[✓] exited: '{}'", tasks[idx].cmd);
        }

        // Move to next index.
        idx += 1;
    }

    eprintln!("[*] all tasks finished.");
}

// ------------------------------------------------------------
//  Dummy ctrlc module: provides a stub handler so we compile
//  without depending on the real crate `ctrlc`.
// ------------------------------------------------------------
// Define a module named ctrlc.
mod ctrlc {
    // Define a public function named set_handler.
    // It is generic over some type F, which must implement:
    //   - Fn(): a callable type (no args, no return)
    //   - Send: can be sent to another thread
    //   - 'static: has no non-static references (lives forever)
    //
    // The function takes one parameter, called `_f`, of type F.
    // It returns a Result<(), ()>, which here always succeeds.
    pub fn set_handler<F>(_f: F) -> Result<(), ()>
    where
        F: Fn() + Send + 'static,
    {
        // Simply return Ok(()) (unit value wrapped in a Result)
        Ok(())
    }
}
