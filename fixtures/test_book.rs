//! The test book in `fixtures/test_book`, as a document. Its content files
//! are read the same way as a page.

use rknit_api::ir::*;
use rknit_sources::web::html::read_html;
use std::collections::HashSet;

fn test_book_file(path: &str) -> String {
    format!("{}/test_book/{}", env!("READKNIT_FIXTURES"), path)
}

fn image(path: &str) -> Asset {
    Asset {
        path: path.to_string(),
        mime_type: MimeType::PNG,
        data: std::fs::read(test_book_file(path)).unwrap(),
    }
}

pub fn test_cover() -> Asset {
    image("images/book.png")
}

fn test_section(title: &str, content: &str, sections: Vec<Section>) -> Section {
    let source = format!("https://example.com/book/{}", content);
    let html = std::fs::read_to_string(test_book_file(&format!("content/{}.html", content))).unwrap();
    let assets: HashSet<String> = vec!["images/figure.png".to_string()].into_iter().collect();
    Section {
        title: title.to_string(),
        blocks: read_html(&html, &source, &assets),
        attribution: Attribution {
            source,
            ..Default::default()
        },
        sections,
    }
}

pub fn test_document() -> Document {
    Document {
        details: Details {
            title: "My Awesome Generated Epub".to_string(),
            author: "Ahmed Ali".to_string(),
            publisher: "Ahmed Ali".to_string(),
            description: "Description placeholder".to_string(),
            lang_code: "En".to_string(),
        },
        identifier: "unique_id".to_string(),
        date: Date {
            day: 30,
            month: 6,
            year: 2019,
        },
        sections: vec![
            test_section(
                "Title of Chapter: 1",
                "chapter-1",
                vec![
                    test_section("Title of Section 1 in Chapter: 1", "section-1-of-chapter-1", vec![]),
                    test_section("Title of Section 2 in Chapter: 1", "section-2-of-chapter-1", vec![]),
                    test_section("Title of Section 3 in Chapter: 1", "section-3-of-chapter-1", vec![]),
                ],
            ),
            test_section(
                "Title of Chapter: 2",
                "chapter-2",
                vec![
                    test_section("Title of Section 2 in Chapter: 2", "section-2-of-chapter-2", vec![]),
                    test_section("Title of Section 3 in Chapter: 2", "section-3-of-chapter-2", vec![]),
                ],
            ),
        ],
        assets: vec![image("images/figure.png")],
        missing: vec![],
        reserved: vec![],
    }
}
