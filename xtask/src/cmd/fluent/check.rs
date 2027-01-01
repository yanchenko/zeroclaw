use crate::cmd::fluent::catalog::{message_ids, web_entries};
use crate::util::*;
use std::path::Path;

pub fn run(catalog: Option<&str>) -> anyhow::Result<()> {
    let root = repo_root();

    let mut error_count = 0;
    let mut checked_any = false;

    for locales_dir in fluent_catalog_roots_for(&root, catalog)? {
        if !locales_dir.exists() {
            continue;
        }
        checked_any = true;
        for locale in fluent_locales_in(&locales_dir)? {
            let locale_dir = locales_dir.join(&locale);
            let files = ftl_files_in(&locale_dir)?;
            if locales_dir == root.join("web/locales") {
                anyhow::ensure!(
                    files == [locale_dir.join("web.ftl")],
                    "web locale {locale} must contain exactly web.ftl"
                );
            }
            for ftl_path in files {
                let errors = if locales_dir == root.join("web/locales") {
                    match web_entries(&std::fs::read_to_string(&ftl_path)?) {
                        Ok(_) => vec![],
                        Err(err) => vec![(1, err.to_string())],
                    }
                } else {
                    check_ftl_file(&ftl_path)?
                };
                if errors.is_empty() {
                    println!("ok  {}", ftl_path.display());
                } else {
                    for (line_no, msg) in &errors {
                        eprintln!("{}:{}: {}", ftl_path.display(), line_no, msg);
                        error_count += 1;
                    }
                }
            }
        }
    }

    if !checked_any {
        anyhow::bail!("no fluent catalogue roots found");
    }
    if error_count > 0 {
        anyhow::bail!("{error_count} FTL syntax error(s) found");
    }
    Ok(())
}

fn check_ftl_file(path: &Path) -> anyhow::Result<Vec<(usize, String)>> {
    let src = std::fs::read_to_string(path)?;
    Ok(match message_ids(&src) {
        Ok(_) => vec![],
        Err(errors) => errors
            .into_iter()
            .map(|error| (error.line, error.message))
            .collect(),
    })
}
