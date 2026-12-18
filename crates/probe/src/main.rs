use std::io::{self, Write};

fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    for tick in 0..1024 {
        out.write_all(&rera21_probe::sample(tick).to_bytes())?;
    }
    out.flush()
}
