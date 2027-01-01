//! Replay the same newline-delimited battle requests as the browser worker.
use rera21_match::battle::BattleSession;
use std::io::{self, BufRead, Write};
use std::time::Instant;

fn main() -> io::Result<()> {
    let mut session = BattleSession::new();
    let mut output = io::BufWriter::new(io::stdout().lock());
    let mut bytes = Vec::new();
    for line in io::stdin().lock().lines() {
        let request = line?;
        bytes.clear();
        let start = Instant::now();
        let response = rera21_match::parallel_replay::frame(&mut session, request.as_bytes());
        serde_json::to_writer(&mut bytes, &response)?;
        let nanos = start.elapsed().as_nanos();
        let stamp = session.sync_stamp().expect("active battle");
        let tasks = rera21_parallel::completed_tasks();
        write!(output, "{stamp:016x}\t{tasks}\t{nanos}\t")?;
        output.write_all(&bytes)?;
        writeln!(output)?;
        output.flush()?;
    }
    Ok(())
}
