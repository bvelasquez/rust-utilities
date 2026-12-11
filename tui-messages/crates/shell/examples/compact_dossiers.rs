fn main() {
    match tm_shell::ai::compact_all_dossiers() {
        Ok(((me_before, me_after), (files, them_before, them_after))) => {
            println!(
                "Me: {me_before} → {me_after}; Them: {them_before} → {them_after} across {files} chats"
            );
        }
        Err(e) => {
            eprintln!("compact failed: {e}");
            std::process::exit(1);
        }
    }
}
