pub fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("--display-confirmation") {
        let _ = args.next();
        let deadline = args.next().and_then(|value| value.parse::<u64>().ok());
        let Some(deadline) = deadline.filter(|_| args.next().is_none()) else {
            eprintln!("flamewm-settings: invalid confirmation deadline");
            std::process::exit(2);
        };
        let status = match flamewm_settings::runtime::run_display_confirmation(deadline) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(error) => {
                eprintln!("flamewm-settings: display confirmation: {error}");
                2
            }
        };
        std::process::exit(status);
    }
    let options = match flamewm_settings::runtime::launch::parse_args(args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("flamewm-settings: {error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = flamewm_settings::runtime::run(options) {
        eprintln!("flamewm-settings: {error}");
        std::process::exit(1);
    }
}
