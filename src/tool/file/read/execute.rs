//! 按文件类型读取内容，在适用的检索路径中切分长文本并排序相关片段。

use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::Path,
};

use crate::tools::file_read::r#impl::ReadFileArgs;

const MAX_RESPONSE_BYTES: usize = 32 * 1024;

pub fn read(args: &ReadFileArgs) -> anyhow::Result<String> {
    let path = Path::new(&args.file_path);
    let file = fs::File::open(path)?;
    anyhow::ensure!(
        file.metadata()?.len() <= super::formats::MAX_INPUT as u64,
        "单个文件读取上限为 32 MiB"
    );
    let mut file = file.take(super::formats::MAX_INPUT as u64 + 1);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "csv" | "tsv" => read_table(file, extension == "tsv", args),
        "docx" | "xlsx" | "xls" | "xlsb" | "ods" | "zip" | "pdf" => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            let content = super::formats::extract(&args.file_path, &bytes)?;
            read_lines(BufReader::new(content.as_bytes()), args)
        }
        _ => read_lines(BufReader::new(file), args),
    }
}

fn read_lines(reader: impl BufRead, args: &ReadFileArgs) -> anyhow::Result<String> {
    let mut result = String::new();
    for (index, line) in reader
        .lines()
        .enumerate()
        .skip(args.start_line.saturating_sub(1))
    {
        let row = index + 1;
        if args.end_line >= 0 && row > args.end_line as usize {
            break;
        }
        if !write_row(&mut result, &format!("{row:<4} | {}\n", line?), row) {
            break;
        }
    }
    Ok(result)
}

fn write_row(result: &mut String, text: &str, row: usize) -> bool {
    if result.len() + text.len() > MAX_RESPONSE_BYTES {
        result.push_str(&format!(
            "\n[达到单次读取上限，可用 start_line={row} 继续。若单行过长，建议导入沙箱处理。]\n"
        ));
        return false;
    }
    result.push_str(text);
    true
}

fn read_table(file: impl Read, tsv: bool, args: &ReadFileArgs) -> anyhow::Result<String> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(if tsv { b'\t' } else { b',' })
        .from_reader(file);
    let headers = reader.headers()?.clone();
    let mut table = String::new();
    let heading = format!(
        "| {} |\n|{}|\n",
        headers.iter().collect::<Vec<_>>().join(" | "),
        "---|".repeat(headers.len())
    );
    if !write_row(&mut table, &heading, 1) {
        return Ok(table);
    }
    for (index, record) in reader
        .records()
        .enumerate()
        .skip(args.start_line.saturating_sub(1))
    {
        let row = index + 1;
        if args.end_line >= 0 && row > args.end_line as usize {
            break;
        }
        let line = format!("| {} |\n", record?.iter().collect::<Vec<_>>().join(" | "));
        if !write_row(&mut table, &line, row) {
            break;
        }
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_csv_returns_a_continuation_row_without_dropping_data() {
        let data = format!("name,count\n{}last,7\n", "item,3\n".repeat(4_000));
        let mut args = ReadFileArgs {
            file_path: "fixture.csv".into(),
            start_line: 1,
            end_line: -1,
        };
        let first = read_table(data.as_bytes(), false, &args).unwrap();
        let (_, next) = first.split_once("start_line=").unwrap();
        let digits: String = next.chars().take_while(char::is_ascii_digit).collect();
        args.start_line = digits.parse().unwrap();
        assert!(!first.contains("| last | 7 |"));
        let second = read_table(data.as_bytes(), false, &args).unwrap();
        assert!(second.contains("| last | 7 |"));
        assert_eq!(
            first.matches("| item | 3 |").count() + second.matches("| item | 3 |").count(),
            4_000
        );
    }
}
