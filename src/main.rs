use audio_bridge::{HELP, app, diagnostic_report, platform};
fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["--help"] || args == ["-h"] {
        print!("{HELP}");
        return Ok(());
    }
    if args == ["--diagnose"] {
        return diagnostic_report::standalone();
    }
    if args == ["--list"] {
        let _apartment = platform::Apartment::new().map_err(|e| e.to_string())?;
        let devices = platform::list().map_err(|e| e.to_string())?;
        platform::print_devices(&devices);
        return Ok(());
    }
    if !args.is_empty() {
        return Err("Argument inconnu. Utiliser --help".into());
    }
    app::run()
}
/// True when this console exists only for us (launched by double-click):
/// it then disappears with the process, before an error can be read.
fn console_closes_with_us() -> bool {
    let mut processes = [0u32; 2];
    // SAFETY: the buffer is valid for its length; the count is only compared.
    unsafe { windows::Win32::System::Console::GetConsoleProcessList(&mut processes) == 1 }
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Erreur : {e}");
        if std::io::IsTerminal::is_terminal(&std::io::stdin()) && console_closes_with_us() {
            eprintln!("Appuyer sur Entree pour fermer.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        std::process::exit(1);
    }
}
