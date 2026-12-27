use runner::{rules::Mode, scan, size};
fn main() {
    let arg = std::env::args().nth(1);
    let mut found = false;
    for (drive, free, total) in scan::drives() {
        println!(
            "{}   {} free of {}",
            drive.display(),
            size(free),
            size(total)
        );
        if arg.as_ref().is_some_and(|s| {
            s.trim_end_matches('\\')
                .eq_ignore_ascii_case(drive.display().to_string().trim_end_matches('\\'))
        }) {
            found = true;
            let g = scan::Progress::default();
            match scan::run(Mode::Videos, &drive, 0, &g) {
                Ok(v) => {
                    for i in v.iter().take(20) {
                        println!("{:>12}  {}", size(i.size), i.path.display())
                    }
                }
                Err(e) => eprintln!("{e}"),
            }
        }
    }
    if !found {
        println!("Usage: runner-cli.exe C:")
    }
}
