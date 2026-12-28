// A faithful port of legacy.sh. Build with --cfg corrected for the repair.
use std::{env, fs, path::PathBuf};

fn main() {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let input = fs::read_to_string(args.next().unwrap().join("counts.txt")).unwrap();
    let mut result = String::new();
    for row in input.lines() {
        let mut fields = row.split_whitespace();
        let id = fields.next().unwrap();
        let control = fields.next().unwrap().parse::<i64>().unwrap();
        let treated = fields.next().unwrap().parse::<i64>().unwrap();
        let delta = if cfg!(corrected) {
            treated - control
        } else {
            control - treated
        };
        result.push_str(&format!("{id} {delta}\n"));
    }
    fs::write(args.next().unwrap().join("delta.txt"), result).unwrap();
}
