use crate::cmd::fluent::catalog::{
    append_web_entries, encode_web_entries, parse_web_translation_response, web_entries,
};
use crate::util::*;
use anyhow::Context as _;
use std::path::{Path, PathBuf};
use zeroclaw_api::model_provider::ModelProvider;
use zeroclaw_providers::ProviderDispatch;

const DEFAULT_BATCH_SIZE: usize = 50;

pub fn run(
    locale: Option<&str>,
    force: bool,
    model_provider: Option<&str>,
    config_dir: Option<&str>,
    catalog: Option<&str>,
    batch: Option<usize>,
) -> anyhow::Result<()> {
    let root = repo_root();

    let official = locales();
    let targets: Vec<String> = match locale {
        Some(l) => vec![l.to_string()],
        None => official
            .iter()
            .filter(|l| l.as_str() != "en")
            .cloned()
            .collect(),
    };
    // The browser has its own existing locale directories; the runtime and
    // docs registry remains unchanged. Resolve before any provider work.
    let web_dir = root.join("web/locales");
    let selected_roots = fluent_catalog_roots_for(&root, catalog)?;
    let selected_web_targets = if selected_roots.contains(&web_dir) {
        web_targets(
            &fluent_locales_in(&web_dir)?,
            &official,
            locale,
            catalog == Some("web"),
        )?
    } else {
        Vec::new()
    };
    if catalog.is_none() && locale.is_some_and(|l| !official.iter().any(|o| o == l)) {
        anyhow::ensure!(
            !selected_web_targets.is_empty(),
            "unknown locale; register it explicitly before filling"
        );
    }

    let provider_name = model_provider.ok_or_else(|| {
        anyhow::Error::msg(
            "--model-provider <alias> is required (configured under [providers.models.<kind>.<alias>] in config.toml)",
        )
    })?;
    // The runtime provider stack resolves endpoint, auth, and wire protocol
    // per family and decrypts secrets — nothing is hand-rolled here.
    let (provider, model) = build_model_provider(provider_name, config_dir)?;
    let batch_size = batch.unwrap_or(DEFAULT_BATCH_SIZE).max(1);

    let mut filled_any = false;
    for locales_dir in selected_roots {
        let web = locales_dir == web_dir;
        let targets = if web {
            &selected_web_targets
        } else if catalog.is_none() && locale.is_some_and(|l| !official.iter().any(|o| o == l)) {
            // A web-only locale must not create new runtime/TUI catalogues.
            continue;
        } else {
            &targets
        };
        let en_dir = locales_dir.join("en");
        if !en_dir.exists() {
            continue;
        }
        filled_any = true;

        for target_locale in targets {
            let target_dir = locales_dir.join(target_locale);
            if !web {
                std::fs::create_dir_all(&target_dir)?;
            }

            for ftl_path in ftl_files_in(&en_dir)? {
                let filename = ftl_path.file_name().with_context(|| {
                    format!(
                        "Fluent catalogue path has no file name: {}",
                        ftl_path.display()
                    )
                })?;
                let target_ftl = target_dir.join(filename);

                if web {
                    fill_web_ftl_file(
                        &ftl_path,
                        &target_ftl,
                        target_locale,
                        force,
                        provider.as_ref(),
                        &model,
                        batch_size,
                    )?;
                    continue;
                }
                fill_ftl_file(
                    &ftl_path,
                    &target_ftl,
                    target_locale,
                    force,
                    provider.as_ref(),
                    &model,
                    batch_size,
                )?;
            }
        }
    }

    if !filled_any {
        anyhow::bail!("no fluent catalogue roots with an en/ dir found");
    }

    Ok(())
}

fn web_targets(
    available: &[String],
    official: &[String],
    locale: Option<&str>,
    web_only: bool,
) -> anyhow::Result<Vec<String>> {
    let alias = |locale: &str| {
        if locale == "zh-CN" {
            "zh".to_owned()
        } else {
            locale.to_owned()
        }
    };
    if let Some(locale) = locale {
        let target = alias(locale);
        if available.contains(&target) && target != "en" {
            return Ok(vec![target]);
        }
        anyhow::ensure!(
            !web_only,
            "unsupported web locale {locale}; register it first"
        );
        return Ok(Vec::new());
    }
    let mut targets = if web_only {
        available.to_vec()
    } else {
        official
            .iter()
            .map(|locale| alias(locale))
            .filter(|locale| available.contains(locale))
            .collect()
    };
    targets.retain(|locale| locale != "en");
    targets.sort();
    targets.dedup();
    Ok(targets)
}

fn validate_web_translation(original: &str, translated: &str) -> anyhow::Result<()> {
    fn edges(value: &str) -> (&str, &str) {
        let start = value.len() - value.trim_start().len();
        let end = value.trim_end().len();
        (&value[..start], &value[end..])
    }
    // Treat balanced brace groups (including nested templates) and unmatched
    // literal braces as part of the original string, not Fluent variables.
    fn placeholders(value: &str) -> Vec<&str> {
        let mut groups = Vec::new();
        let mut depth = 0usize;
        let mut start = 0;
        for (index, ch) in value.char_indices() {
            match ch {
                '{' => {
                    if depth == 0 {
                        start = index;
                    }
                    depth += 1;
                }
                '}' if depth > 0 => {
                    depth -= 1;
                    if depth == 0 {
                        groups.push(&value[start..=index]);
                    }
                }
                '}' => groups.push(&value[index..=index]),
                _ => {}
            }
        }
        if depth > 0 {
            groups.push(&value[start..]);
        }
        groups.sort_unstable();
        groups
    }
    anyhow::ensure!(!translated.trim().is_empty(), "empty translated web value");
    anyhow::ensure!(
        edges(original) == edges(translated),
        "translated web value changed edge whitespace"
    );
    anyhow::ensure!(
        placeholders(original) == placeholders(translated),
        "translated web value changed literal placeholders"
    );
    Ok(())
}

fn fill_web_ftl_file(
    en_path: &Path,
    target_path: &Path,
    locale: &str,
    force: bool,
    provider: &dyn ModelProvider,
    model: &str,
    batch_size: usize,
) -> anyhow::Result<()> {
    let en_entries = web_entries(&std::fs::read_to_string(en_path)?)?;
    // Only registered existing web locale files may be filled.
    let mut target_source = std::fs::read_to_string(target_path)?;
    let mut target_entries = web_entries(&target_source)?;
    let to_translate: Vec<_> = en_entries
        .into_iter()
        .filter(|(key, _)| force || !target_entries.iter().any(|(present, _)| present == key))
        .collect();
    for chunk in to_translate.chunks(batch_size) {
        // Send the decoded display string, not the Fluent syntax/escapes.
        let translated = call_api(provider, model, locale_display_name(locale), chunk, true)?;
        anyhow::ensure!(
            translated.len() == chunk.len(),
            "incomplete web translation response"
        );
        for (key, value) in &translated {
            let (_, original) = chunk
                .iter()
                .find(|(requested, _)| requested == key)
                .ok_or_else(|| {
                    anyhow::Error::msg(format!("unexpected web translation key {key}"))
                })?;
            validate_web_translation(original, value)?;
        }
        let encoded = if force {
            for (key, value) in translated {
                if let Some(entry) = target_entries
                    .iter_mut()
                    .find(|(present, _)| present == &key)
                {
                    entry.1 = value;
                } else {
                    target_entries.push((key, value));
                }
            }
            encode_web_entries(&target_entries)?
        } else {
            let encoded = append_web_entries(&target_source, &translated)?;
            target_entries.extend(translated);
            encoded
        };
        // Validate the entire batch before atomically replacing the locale.
        let temporary = target_path.with_extension(format!("ftl.{}.tmp", std::process::id()));
        let result = std::fs::write(&temporary, &encoded)
            .and_then(|()| std::fs::rename(&temporary, target_path));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result?;
        target_source = encoded;
        println!("    wrote {}", target_path.display());
    }
    Ok(())
}

fn fill_ftl_file(
    en_path: &Path,
    target_path: &PathBuf,
    locale: &str,
    force: bool,
    provider: &dyn ModelProvider,
    model: &str,
    batch_size: usize,
) -> anyhow::Result<()> {
    let en_entries = parse_ftl(&std::fs::read_to_string(en_path)?);
    let mut target_entries: Vec<(String, String)> = if target_path.exists() {
        parse_ftl(&std::fs::read_to_string(target_path)?)
    } else {
        vec![]
    };

    let existing_keys: std::collections::HashSet<String> =
        target_entries.iter().map(|(k, _)| k.clone()).collect();

    let to_translate: Vec<(String, String)> = en_entries
        .iter()
        .filter(|(key, _)| force || !existing_keys.contains(key))
        .cloned()
        .collect();

    if to_translate.is_empty() {
        println!(
            "==> {locale}/{}: up to date, skipping AI step",
            en_path.file_name().unwrap().to_string_lossy()
        );
        return Ok(());
    }

    println!(
        "==> {locale}/{}: AI-filling {} entries",
        en_path.file_name().unwrap().to_string_lossy(),
        to_translate.len()
    );

    let locale_name = locale_display_name(locale);

    for chunk in to_translate.chunks(batch_size) {
        let translated = call_api(provider, model, locale_name, chunk, false)?;

        // Merge: update existing or append new
        for (key, value) in translated {
            if let Some(entry) = target_entries.iter_mut().find(|(k, _)| k == &key) {
                entry.1 = value;
            } else {
                target_entries.push((key, value));
            }
        }

        // Write after each batch for incremental safety
        write_ftl(target_path, &en_entries, &target_entries)?;
        println!("    wrote {}", target_path.display());
    }

    Ok(())
}

fn call_api(
    provider: &dyn ModelProvider,
    model: &str,
    locale_name: &str,
    entries: &[(String, String)],
    web: bool,
) -> anyhow::Result<Vec<(String, String)>> {
    let input_obj: serde_json::Map<String, serde_json::Value> = entries
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
        .collect();

    let mut system = format!(
        "You are a translator. Translate UI strings from English to {locale_name}.\n\
         Rules:\n\
         - Return ONLY a JSON object mapping each key to its translated string value.\n\
         - Do NOT translate: proper nouns, brand names (e.g. ZeroClaw, Anthropic), command names, \
           technical identifiers, or code examples.\n\
         - Preserve exactly: Fluent placeholders ({{ variable }}), special syntax, and escape sequences.\n\
         - Do NOT wrap output in markdown code fences."
    );
    if web {
        system.push_str("\nThese are decoded dashboard strings, not Fluent syntax. Preserve literal brace groups and leading/trailing whitespace exactly. Return every requested key and no others.");
    }
    let user_content = serde_json::to_string(&input_obj)?;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let content = rt.block_on(async {
        ProviderDispatch::from_ref(provider)
            .chat_with_system(Some(&system), &user_content, model, None)
            .await
    })?;

    // Strip markdown code fences and stray inline backticks. Models sometimes
    // wrap a single-line JSON response in `` `…` `` instead of a fenced block,
    // so handle both shapes.
    let json_str = content
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .trim_start_matches('`')
        .trim_end_matches('`')
        .trim();

    if web {
        return parse_web_translation_response(json_str);
    }

    let translations: serde_json::Value = serde_json::from_str(json_str).map_err(|e| {
        anyhow::Error::msg(format!("Failed to parse translation JSON: {e}\n{json_str}"))
    })?;

    let obj = translations
        .as_object()
        .ok_or_else(|| anyhow::Error::msg("Expected JSON object in translation response"))?;

    let mut result = vec![];
    for (key, value) in obj {
        if let Some(translated) = value.as_str() {
            result.push((key.clone(), translated.to_string()));
        }
    }

    Ok(result)
}

/// Parse an FTL file into an ordered list of (key, value) pairs.
/// Handles both single-line (`key = value`) and multi-line (indented continuation) FTL values.
fn parse_ftl(src: &str) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = vec![];
    let mut current_key: Option<String> = None;
    let mut current_lines: Vec<String> = vec![];

    for line in src.lines() {
        // Continuation line of a multi-line value (4-space or tab indent)
        if (line.starts_with("    ") || line.starts_with('\t')) && current_key.is_some() {
            current_lines.push(line.trim().to_string());
            continue;
        }

        let trimmed = line.trim();

        // Blank line: part of multi-line value if inside one, otherwise ignored
        if trimmed.is_empty() {
            if current_key.is_some() {
                current_lines.push(String::new());
            }
            continue;
        }

        // Comment or term: flush pending entry and skip
        if trimmed.starts_with('#') || trimmed.starts_with('-') {
            flush_entry(&mut entries, &mut current_key, &mut current_lines);
            continue;
        }

        // New `key = value` or `key =` (multi-line) line
        let parsed_kv = if let Some((k, v)) = trimmed.split_once(" = ") {
            Some((k.trim(), v.trim()))
        } else {
            trimmed.strip_suffix(" =").map(|k| (k.trim(), ""))
        };
        if let Some((key, value)) = parsed_kv {
            flush_entry(&mut entries, &mut current_key, &mut current_lines);
            current_key = Some(key.to_string());
            if !value.is_empty() {
                current_lines.push(value.to_string());
            }
        }
    }

    flush_entry(&mut entries, &mut current_key, &mut current_lines);
    entries
}

fn flush_entry(
    entries: &mut Vec<(String, String)>,
    key: &mut Option<String>,
    lines: &mut Vec<String>,
) {
    if let Some(k) = key.take() {
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let value = lines.join("\n");
        if !value.is_empty() {
            entries.push((k, value));
        }
        lines.clear();
    }
}

fn write_ftl_entry(out: &mut String, key: &str, value: &str) {
    if value.contains('\n') {
        out.push_str(&format!("{key} =\n"));
        for line in value.lines() {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push_str(&format!("    {line}\n"));
            }
        }
    } else {
        out.push_str(&format!("{key} = {value}\n"));
    }
}

/// Write a locale FTL file, using en_entries to preserve key order and comments.
/// Keys not in en_entries (locale-only additions) are appended at the end.
fn write_ftl(
    path: &Path,
    en_entries: &[(String, String)],
    locale_entries: &[(String, String)],
) -> anyhow::Result<()> {
    let locale_map: std::collections::HashMap<&str, &str> = locale_entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let mut out = String::new();

    for (key, _en_value) in en_entries {
        if let Some(translated) = locale_map.get(key.as_str()) {
            write_ftl_entry(&mut out, key, translated);
        }
        // Keys not yet translated are omitted (runtime falls back to English)
    }

    // Append any locale-only keys not in en (shouldn't normally exist, but be safe)
    let en_set: std::collections::HashSet<&str> =
        en_entries.iter().map(|(k, _)| k.as_str()).collect();
    for (key, value) in locale_entries {
        if !en_set.contains(key.as_str()) {
            write_ftl_entry(&mut out, key, value);
        }
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, out)?;
    Ok(())
}

fn locale_display_name(locale: &str) -> &str {
    match locale {
        "ja" | "ja-JP" => "Japanese",
        "zh" | "zh-CN" => "Simplified Chinese",
        "zh-TW" => "Traditional Chinese",
        "ko" | "ko-KR" => "Korean",
        "fr" | "fr-FR" => "French",
        "de" | "de-DE" => "German",
        "es" | "es-ES" => "Spanish",
        "pt" | "pt-BR" => "Brazilian Portuguese",
        "ru" | "ru-RU" => "Russian",
        "ar" => "Arabic",
        "hi" | "hi-IN" => "Hindi",
        "it" | "it-IT" => "Italian",
        "nl" | "nl-NL" => "Dutch",
        "pl" | "pl-PL" => "Polish",
        "sv" | "sv-SE" => "Swedish",
        "tr" | "tr-TR" => "Turkish",
        "vi" | "vi-VN" => "Vietnamese",
        "bn" => "Bengali",
        "cs" => "Czech",
        "da" => "Danish",
        "el" => "Greek",
        "fi" => "Finnish",
        "he" => "Hebrew",
        "hu" => "Hungarian",
        "id" => "Indonesian",
        "nb" => "Norwegian Bokmål",
        "ro" => "Romanian",
        "th" => "Thai",
        "tl" => "Tagalog",
        "uk" => "Ukrainian",
        "ur" => "Urdu",
        other => other,
    }
}

#[cfg(test)]
mod web_tests {
    use super::*;

    #[test]
    fn web_targets_map_chinese_and_do_not_create_unregistered_dirs() {
        let available = ["en", "de", "fr", "zh"].map(str::to_owned);
        let official = ["en", "fr", "zh-CN"].map(str::to_owned);
        assert_eq!(
            web_targets(&available, &official, None, false).unwrap(),
            vec!["fr", "zh"]
        );
        assert_eq!(
            web_targets(&available, &official, None, true).unwrap(),
            vec!["de", "fr", "zh"]
        );
        assert_eq!(
            web_targets(&available, &official, Some("zh-CN"), true).unwrap(),
            vec!["zh"]
        );
        assert!(web_targets(&available, &official, Some("xx"), true).is_err());
        assert!(web_targets(&available, &official, Some("../de"), true).is_err());
    }

    #[test]
    fn web_fill_preserves_literal_placeholders_and_edge_whitespace() {
        let original = " {name} {path} {name}: ";
        assert!(validate_web_translation(original, " {path} {name} {name}: ").is_ok());
        assert!(validate_web_translation(original, " {name} {path}: ").is_err());
        assert!(validate_web_translation(original, "{name} {path} {name}: ").is_err());
        assert!(validate_web_translation(original, " {name} {path} {name}:  ").is_err());
    }
}
