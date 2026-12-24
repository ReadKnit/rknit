use rknit_api::contract::{safe_note_title, SECTION_NUMBERS};
use rknit_api::ir::Section;

mod logseq;
mod notion;
mod obsidian;
mod roam;
mod textpack;

pub use logseq::LogseqPages;
pub use notion::NotionZip;
pub use obsidian::ObsidianVault;
pub use roam::RoamJson;
pub use textpack::TextPack;

fn note_stems<'a>(sections: &'a [&Section]) -> impl Iterator<Item = String> + 'a {
    let digits = sections.len().to_string().len().max(2);
    sections
        .iter()
        .zip(SECTION_NUMBERS)
        .map(move |(section, order)| format!("{order:0digits$} {}", safe_note_title(&section.title, "Chapter")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rknit_api::contract::safe_export_stem;
    use serde::Deserialize;

    #[test]
    fn note_and_export_names_share_the_same_character_rules() {
        #[derive(Deserialize)]
        struct Case {
            title: String,
            export: String,
            note: String,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!("../../../fixtures/export-names.json")).unwrap();
        let sections: Vec<_> = cases
            .iter()
            .map(|case| Section {
                title: case.title.clone(),
                ..Default::default()
            })
            .collect();
        let ordered: Vec<_> = sections.iter().collect();
        for (case, stem) in cases.iter().zip(note_stems(&ordered)) {
            assert_eq!(safe_export_stem(&case.title), case.export);
            assert_eq!(stem, case.note);
        }
    }
}
