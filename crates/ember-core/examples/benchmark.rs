//! Local, read-only comparison. Only originals are opened. Dated copies supply labels.
use chrono::NaiveDate;
use ember_core::{analyze_image, finder, load_rgb, stampnet, EngineOptions, Status};
use std::{collections::BTreeMap, env, fs, path::Path};

fn label(name: &str) -> Option<(&str, &str)> {
    let (date, original) = name.split_once('_')?;
    (date.len() == 10
        && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
        && !original.is_empty())
    .then_some((original, date))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let dir = args.next().ok_or("usage: benchmark FOLDER [--blank NAME] [--width FRACTION] [--reader BIN] [--finder ONNX] [--normal]")?;
    let mut expected = BTreeMap::new();
    let mut opts = EngineOptions::default();
    let mut both = true;
    for item in fs::read_dir(&dir)? {
        let item = item?;
        if !item.file_type()?.is_file() {
            continue;
        }
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        if image::ImageFormat::from_path(name).is_err() {
            continue;
        }
        if let Some((key, date)) = label(name) {
            if expected.insert(key.to_owned(), date.to_owned()).is_some() {
                return Err(format!("Conflicting labels for {key}").into());
            }
        }
    }
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--trace" => ember_core::diag::set_level(ember_core::diag::DETAIL),
            "--normal" => both = false,
            "--width" => {
                opts.window_length = args.next().ok_or("missing width")?.parse()?;
                if !(0.1..=1.).contains(&opts.window_length) {
                    return Err("invalid width".into());
                }
            }
            "--reader" => {
                stampnet::install_override(&fs::read(args.next().ok_or("missing reader")?)?)?
            }
            "--finder" => {
                finder::install_override(&fs::read(args.next().ok_or("missing finder")?)?)?
            }
            "--blank" => {
                let key = args.next().ok_or("missing blank filename")?;
                if Path::new(&key).file_name().and_then(|s| s.to_str()) != Some(&key)
                    || expected.insert(key, String::new()).is_some()
                {
                    return Err("Invalid or conflicting blank filename".into());
                }
            }
            _ => return Err(format!("Unknown argument {flag}").into()),
        }
    }
    if expected.is_empty() {
        return Err("No YYYY-MM-DD_original.ext labels".into());
    }
    eprintln!(
        "Finder available = {}, reader available = {}, width = {}",
        finder::available(),
        stampnet::available(),
        opts.window_length
    );
    println!("file,expected,mode,predicted,status,confidence,ms");
    let mut totals = [[0usize; 6]; 2];
    for (key, date) in expected {
        let img = load_rgb(&Path::new(&dir).join(&key)).map_err(|e| format!("{key}: {e:?}"))?;
        ember_core::diag::begin();
        let scans = if both {
            let (normal, deep) = ember_core::boost::compare_scans(&img, &opts);
            vec![normal, deep]
        } else {
            vec![analyze_image(&img, &opts)]
        };
        for line in ember_core::diag::take() {
            if line.starts_with("Deep Scan") {
                eprintln!("{key} {line}");
            }
        }
        for (idx, a) in scans.into_iter().enumerate() {
            let deep = idx == 1;
            let r = a.best.as_ref();
            let pred = r.and_then(|v| v.date.as_deref()).unwrap_or("");
            let mode = if deep { "deep" } else { "normal" };
            println!(
                "\"{}\",{date},{mode},{pred},{:?},{:.3},{}",
                key.replace('"', "\"\""),
                a.status,
                r.map_or(0., |v| v.confidence),
                a.elapsed_ms
            );
            let n = &mut totals[deep as usize];
            n[0] += usize::from(!date.is_empty());
            n[1] += usize::from(!date.is_empty() && pred == date);
            n[2] += usize::from(a.status == Status::Ok && pred == date);
            n[3] += usize::from(a.status == Status::Ok && pred != date);
            n[4] += usize::from(date.is_empty());
            n[5] += usize::from(date.is_empty() && !pred.is_empty());
        }
    }
    for (mode, [dated, right, ok, wrong, blanks, false_dates]) in ["normal", "deep"]
        .into_iter()
        .zip(totals)
        .take(if both { 2 } else { 1 })
    {
        eprintln!("{mode} correct {right}/{dated}, correct Read {ok}, wrong Read {wrong}, false suggestions on blanks {false_dates}/{blanks}");
    }
    Ok(())
}
#[test]
fn parse_only_valid_prefixes() {
    assert_eq!(label("2000-02-29_a_b.png"), Some(("a_b.png", "2000-02-29")));
    assert_eq!(label("2001-02-29_a.png"), None);
}
