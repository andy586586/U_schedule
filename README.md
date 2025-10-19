# U_schedule is a custom scheduler for Windows 10/11, written in Rust
- A scheduling algorithm for process sheduling is derived for a user the longer the OS is alive and processes are run. The custom scheduler starts off as a naive round-robin, but learns from the user's use of processes and learns it's own optimal behaviour. Performance significantly increases after the first 10 min of use.


