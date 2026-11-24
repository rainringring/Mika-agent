//! 在大小和条数限制下，从 PDF、办公文档、表格等本地文件中提取可读文本。
//! Bounded text extraction for local documents and benchmark attachments.
use calamine::{Reader, open_workbook_auto_from_rs};
use quick_xml::{events::Event, name::QName};
use std::io::{Cursor, Read};

pub(super) const MAX_INPUT: usize = 32 * 1024 * 1024;
const MAX_ARCHIVE_EXPANSION: u64 = 64 * 1024 * 1024;
const MAX_TEXT: usize = 200_000;
const MAX_FILES: usize = 100;

fn checked_archive(bytes: &[u8]) -> anyhow::Result<zip::ZipArchive<Cursor<&[u8]>>> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > MAX_FILES {
        anyhow::bail!("archive has too many entries");
    }
    let mut total = 0u64;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.enclosed_name().is_none() {
            anyhow::bail!("unsafe archive path");
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| anyhow::anyhow!("archive too large"))?;
        if total > MAX_ARCHIVE_EXPANSION {
            anyhow::bail!("archive expands beyond 64 MiB");
        }
    }
    Ok(archive)
}

fn append(output: &mut String, text: &str) -> anyhow::Result<()> {
    if output.len().saturating_add(text.len()) > MAX_TEXT {
        anyhow::bail!("extracted text exceeds 200 KB");
    }
    output.push_str(text);
    Ok(())
}

pub fn extract(name: &str, bytes: &[u8]) -> anyhow::Result<String> {
    extract_inner(name, bytes, 0)
}

fn extract_inner(name: &str, bytes: &[u8], depth: usize) -> anyhow::Result<String> {
    if bytes.len() > MAX_INPUT {
        anyhow::bail!("attachment exceeds 32 MiB");
    }
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "csv" | "json" | "md" => {
            if bytes.len() > MAX_TEXT {
                anyhow::bail!("attachment exceeds 200 KB");
            }
            Ok(std::str::from_utf8(bytes)?.to_owned())
        }
        "pdf" => {
            let document = lopdf::Document::load_mem(bytes)?;
            let mut text = String::new();
            for page in document.get_pages().into_keys() {
                append(&mut text, &document.extract_text(&[page])?)?;
            }
            anyhow::ensure!(!text.trim().is_empty(), "PDF has no extractable text");
            Ok(text)
        }
        "docx" => {
            let mut archive = checked_archive(bytes)?;
            let mut xml = String::new();
            archive
                .by_name("word/document.xml")?
                .read_to_string(&mut xml)?;
            let mut reader = quick_xml::Reader::from_str(&xml);
            let mut out = String::new();
            loop {
                match reader.read_event()? {
                    Event::Start(e) if e.local_name().as_ref() == "t" => {
                        let name = e.name().as_ref().to_owned();
                        let text = reader.read_text(QName(&name))?;
                        append(&mut out, &quick_xml::escape::unescape(text.as_ref())?)?;
                    }
                    Event::End(e) if e.local_name().as_ref() == "p" => append(&mut out, "\n")?,
                    Event::Empty(e) if e.local_name().as_ref() == "tab" => append(&mut out, "\t")?,
                    Event::Eof => break,
                    _ => (),
                }
            }
            Ok(out)
        }
        "xlsx" | "xls" | "xlsb" | "ods" => {
            if ext == "xlsx" || ext == "ods" {
                checked_archive(bytes)?;
            }
            let mut book = open_workbook_auto_from_rs(Cursor::new(bytes))?;
            let mut out = String::new();
            for name in book.sheet_names().to_owned() {
                append(&mut out, &format!("Sheet: {name}\n"))?;
                let range = book.worksheet_range(&name)?;
                for row in range.rows() {
                    let line = row
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\t");
                    append(&mut out, &line)?;
                    append(&mut out, "\n")?;
                }
            }
            Ok(out)
        }
        "zip" => {
            if depth >= 2 {
                anyhow::bail!("archive nesting limit exceeded");
            }
            let mut archive = checked_archive(bytes)?;
            let mut out = String::new();
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i)?;
                if entry.is_dir() {
                    continue;
                }
                let name = entry.name()?.into_owned();
                let mut data = Vec::new();
                entry.read_to_end(&mut data)?;
                match extract_inner(&name, &data, depth + 1) {
                    Ok(text) => {
                        append(&mut out, &format!("\n--- {name} ---\n"))?;
                        append(&mut out, &text)?;
                    }
                    Err(error) => append(
                        &mut out,
                        &format!("\n--- {name}: not extracted ({error}) ---\n"),
                    )?,
                }
            }
            Ok(out)
        }
        _ => anyhow::bail!("unsupported attachment format: {ext}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[tokio::test]
    async fn file_tools_read_pdf_text_and_apply_line_ranges() {
        use crate::{
            agent::ExecutionContext,
            session::model::Session,
            tool::{read_media::ReadMediaTool, tool::Tool},
        };
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.4");
        let pages = document.new_object_id();
        let contents = document.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 20 100 Td (July total: 266.49) Tj ET".to_vec(),
        ));
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        });
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => contents,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        });
        document.objects.insert(
            pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
            }),
        );
        let catalog = document.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
        document.trailer.set("Root", catalog);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("july.pdf");
        document.save(&file).unwrap();
        let mut args = super::super::r#impl::ReadFileArgs {
            file_path: file.to_string_lossy().into_owned(),
            start_line: 1,
            end_line: 1,
        };
        let text = super::super::execute::read(&args).unwrap();
        assert!(text.contains("1    | July total: 266.49"), "{text:?}");
        args.start_line = 2;
        assert!(super::super::execute::read(&args).unwrap().is_empty());
        let reader = ReadMediaTool { audio_model: None };
        let context = ExecutionContext::new(Session::new("pdf-fixture".into(), None));
        let request =
            serde_json::json!({"file_path": args.file_path, "query": "What is the total?"});
        let output = reader
            .execute(&request.to_string(), &context)
            .await
            .unwrap();
        assert!(output.contains("July total: 266.49"));
    }
    fn zip_files(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    #[test]
    fn extracts_docx_and_escapes() {
        let file = zip_files(&[(
            "word/document.xml",
            r#"<w:document xmlns:w="x"><w:p><w:r><w:t>A &amp; B</w:t></w:r></w:p></w:document>"#,
        )]);
        assert_eq!(extract("a.docx", &file).unwrap(), "A & B\n");
    }
    #[test]
    fn extracts_zip_without_writing_files_and_rejects_traversal() {
        let file = zip_files(&[("sub/a.txt", "hello")]);
        assert!(extract("a.zip", &file).unwrap().contains("hello"));
        let unsafe_file = zip_files(&[("../outside.txt", "bad")]);
        assert!(extract("a.zip", &unsafe_file).is_err());
    }
    #[test]
    fn extracts_xlsx_cells() {
        let file = zip_files(&[
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "[Content_Types].xml",
                r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Apple</t></is></c><c r="B1"><v>42</v></c></row></sheetData></worksheet>"#,
            ),
        ]);
        let _check = calamine::Xlsx::new(Cursor::new(&file)).unwrap();
        let text = extract("a.xlsx", &file).unwrap();
        assert!(
            text.contains("Sales") && text.contains("Apple") && text.contains("42"),
            "{text}"
        );
    }
}
