//! Exports a document as a folder of Markdown files: `README.md` with the
//! table of contents, one file per section in reading order with previous/next
//! navigation links, and local images at their asset paths.

mod content;

pub use content::{code_span, escape_line_start, escape_text, fence, link_destination, Markdown};

use rknit_api::contract::{
    missing_page, published, sections_in_order, slug, source_host, visit_inlines, Links, Rendering, Result,
};
use rknit_api::ir::{Document, Inline, Missing, Section};
use rknit_api::plugin::{CapabilitiesProvider, PluginMetadata, RendererPlugin, RendererPluginOutput};
use std::collections::{HashMap, HashSet};

/// The book's first file: its details and its table of contents.
const INDEX_FILE: &str = "README.md";

fn link(text: &str, destination: &str) -> String {
    format!("[{}]({})", escape_text(text), link_destination(destination))
}

/// Returns the title used to list and head a section: its own title, or its position in the book
/// when it has none, because a link without text cannot be selected.
fn section_label(section: &Section, order: usize) -> String {
    if section.title.trim().is_empty() {
        format!("Section {}", order)
    } else {
        section.title.clone()
    }
}

/// Writes a document as a folder of Markdown files.
pub struct MarkdownFolder;

impl MarkdownFolder {
    /// Returns a section's file: its title (`label`), its credits (author, source and publication
    /// date), then its content. For a page that could not be read (`failed`), the file states the
    /// reason.
    fn section_file(
        &self,
        section: &Section,
        label: &str,
        failed: Option<&Missing>,
        file: &str,
        links: &Links,
        linked: &HashSet<String>,
    ) -> String {
        let mut out = format!("# {}\n", escape_text(label));
        let mut credits = vec![];
        if !section.attribution.author.is_empty() {
            credits.push(format!("By {}", escape_text(section.attribution.author.as_str())));
        }
        if let Some(host) = source_host(section) {
            credits.push(format!(
                "Source: {}",
                link(host.as_str(), section.attribution.source.as_str())
            ));
        }
        if let Some(published) = published(section) {
            credits.push(format!("Published {}", escape_text(published.text.as_str())));
        }
        if !credits.is_empty() {
            out.push_str(&format!("\n*{}*\n", credits.join(" · ")));
        }
        if let Some(failed) = failed {
            out.push_str(&format!(
                "\n> **This page couldn't be read.** {}\n",
                escape_text(failed.reason.as_str())
            ));
        }
        let content = Markdown {
            href: &|href| links.localize(href, file),
            linked_anchors: linked,
        }
        .blocks(&section.blocks);
        if !content.is_empty() {
            out.push_str(&format!("\n{}\n", content));
        }
        out
    }

    /// Returns `README.md`: the book's details and its sections in reading order, each listed by
    /// its label and linked to its file.
    fn index(&self, document: &Document, files: &[String], labels: &[String]) -> String {
        fn contents<'a>(
            sections: &[Section],
            depth: usize,
            listed: &mut impl Iterator<Item = (&'a String, &'a String)>,
            out: &mut String,
        ) {
            for section in sections {
                let (label, file) = listed
                    .next()
                    .map(|(label, file)| (label.as_str(), file.as_str()))
                    .unwrap_or_default();
                out.push_str(&format!("{}- {}\n", "  ".repeat(depth), link(label, file)));
                contents(&section.sections, depth + 1, listed, out);
            }
        }
        let details = &document.details;
        let mut out = format!("# {}\n", escape_text(details.title.as_str()));
        if !details.author.is_empty() {
            out.push_str(&format!("\n*By {}*\n", escape_text(details.author.as_str())));
        }
        if !details.description.is_empty() {
            out.push_str(&format!("\n{}\n", escape_text(details.description.as_str())));
        }
        out.push_str("\n## Contents\n\n");
        contents(&document.sections, 0, &mut labels.iter().zip(files), &mut out);
        out
    }
}

/// Returns the file name of each section of `document` in its Markdown folder, in reading order:
/// its zero-padded position and its title's slug ("03-title.md").
pub fn section_files(document: &Document) -> Vec<String> {
    let sections = sections_in_order(document);
    let digits = sections.len().to_string().len().max(2);
    sections
        .iter()
        .zip(1..)
        .map(|(section, order): (&&Section, u16)| {
            format!(
                "{:0digits$}-{}.md",
                order,
                slug(section.title.as_str()),
                digits = digits
            )
        })
        .collect()
}

impl RendererPlugin for MarkdownFolder {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "markdown".to_string(),
            name: "GitHub Markdown".to_string(),
            description:
                "Linked GitHub-flavored Markdown files per section with a README.md index and local images. ReadKnit is not affiliated with GitHub."
                    .to_string(),
            icon: None,
            version: env!("CARGO_PKG_VERSION").to_string(),
            approved_deps: vec![],
        }
    }

    /// Writes README.md, a file per section, and the images.
    fn render(
        &self,
        document: &Document,
        _: &dyn CapabilitiesProvider,
        output: &mut dyn RendererPluginOutput,
    ) -> Result<Rendering> {
        let sections = sections_in_order(document);
        let files = section_files(document);
        let labels: Vec<String> = sections
            .iter()
            .zip(1..)
            .map(|(section, order)| section_label(section, order))
            .collect();
        let links = Links::new(document, |order, _| files[order as usize - 1].clone());

        // Markdown has no ids, so each anchor that a link points to is given one
        let mut linked: HashMap<String, HashSet<String>> = HashMap::new();
        for (section, file) in sections.iter().zip(&files) {
            visit_inlines(&section.blocks, &mut |inline| {
                if let Inline::Link { href, .. } = inline {
                    let local = links.localize(href, file);
                    if let Some((target, id)) = local.split_once('#') {
                        if !id.is_empty() && !target.contains("://") {
                            let target = if target.is_empty() { file.as_str() } else { target };
                            linked.entry(target.to_string()).or_default().insert(id.to_string());
                        }
                    }
                }
            });
        }

        let none = HashSet::new();
        for (i, (section, file)) in sections.iter().zip(&files).enumerate() {
            let failed = missing_page(document, section);
            let mut markdown = self.section_file(
                section,
                &labels[i],
                failed,
                file,
                &links,
                linked.get(file).unwrap_or(&none),
            );
            let mut navigation = vec![];
            if let Some(previous) = i.checked_sub(1) {
                navigation.push(link(format!("← {}", labels[previous]).as_str(), &files[previous]));
            }
            navigation.push(link("Contents", INDEX_FILE));
            if let Some(next) = labels.get(i + 1) {
                navigation.push(link(format!("{} →", next).as_str(), &files[i + 1]));
            }
            markdown.push_str(&format!("\n---\n\n{}\n", navigation.join(" · ")));
            output.write(file, markdown.as_bytes())?;
        }
        output.write(INDEX_FILE, self.index(document, &files, &labels).as_bytes())?;
        for asset in &document.assets {
            output.write(&asset.path, &asset.data)?;
        }
        Ok(Rendering::at(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::Memory;

    #[test]
    fn a_section_without_a_title_is_listed_and_headed_by_its_place() {
        let section = |title: &str| Section {
            title: title.to_string(),
            ..Default::default()
        };
        let document = Document {
            sections: vec![section("One"), section(" "), section("Three")],
            ..Default::default()
        };
        let mut output = Memory::default();
        MarkdownFolder.render(&document, &(), &mut output).unwrap();
        let file = |path: &str| String::from_utf8(output.files[path].clone()).unwrap();
        assert!(
            file("README.md").ends_with("- [One](01-one.md)\n- [Section 2](02-chapter.md)\n- [Three](03-three.md)\n")
        );
        assert_eq!(
            file("02-chapter.md"),
            "# Section 2\n\n---\n\n[← One](01-one.md) · [Contents](README.md) · [Three →](03-three.md)\n"
        );
        assert!(file("01-one.md").ends_with("[Contents](README.md) · [Section 2 →](02-chapter.md)\n"));
        assert!(file("03-three.md").ends_with("[← Section 2](02-chapter.md) · [Contents](README.md)\n"));
    }
}
