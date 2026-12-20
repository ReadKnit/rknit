use super::dom::{normalize_text, parse_html_document, NodeExt, NodeRef};
use kuchikikiki::NodeData;
use math_core::{LatexToMathML, MathCoreConfig, MathDisplay};
use rknit_api::ir::Inline;
use std::borrow::Cow;

const DRAWN: [&str; 5] = [
    "mjx-container",
    "katex",
    "mwe-math-element",
    "math/tex",
    "MathJax-Element-",
];

const DRAWINGS: &str = r#"mjx-container, .katex, .mwe-math-element, [id^="MathJax-Element-"][id$="-Frame"]"#;

pub(crate) fn with_formulas_as_mathml(html: &str) -> Cow<'_, str> {
    if !DRAWN.iter().any(|marker| html.contains(marker)) && !html.contains("<math") {
        return Cow::Borrowed(html);
    }
    let page = parse_html_document(html);
    let tex = LatexToMathML::new(MathCoreConfig::default(), vec![]).ok();
    for drawing in elements(&page, DRAWINGS) {
        if !in_document(&drawing) {
            continue;
        }
        if let Some(math) = formula_of(&page, &drawing, tex.as_ref()) {
            if math != drawing {
                drawing.insert_before(math);
                drawing.detach();
            }
        }
    }
    for script in elements(&page, r#"script[type^="math/tex"]"#) {
        let display = script
            .attr_value("type")
            .is_some_and(|kind| kind.contains("mode=display"));
        script.insert_before(from_tex(&script.text_contents(), display, tex.as_ref()));
        script.detach();
    }
    for preview in elements(&page, ".MathJax_Preview") {
        preview.detach();
    }
    for math in elements(&page, "math") {
        strip_math_chrome_attributes(&math);
    }
    Cow::Owned(page.to_string())
}

fn strip_math_chrome_attributes(math: &NodeRef) {
    for node in math.inclusive_descendants() {
        let Some(element) = node.as_element() else {
            continue;
        };
        let mut attributes = element.attributes.borrow_mut();
        for name in ["id", "class", "role"] {
            attributes.remove(name);
        }
    }
}

fn elements(node: &NodeRef, selectors: &str) -> Vec<NodeRef> {
    node.select(selectors)
        .map(|found| found.map(|element| element.as_node().clone()).collect())
        .unwrap_or_default()
}

fn in_document(node: &NodeRef) -> bool {
    node.ancestors()
        .any(|ancestor| matches!(ancestor.data(), NodeData::Document(_)))
}

fn formula_of(page: &NodeRef, drawing: &NodeRef, tex: Option<&LatexToMathML>) -> Option<NodeRef> {
    let id = drawing.attr_value("id").unwrap_or_default();
    let script = id
        .strip_suffix("-Frame")
        .and_then(|name| elements(page, &format!(r#"script[id="{name}"]"#)).into_iter().next());
    let source = drawing
        .select_first("mjx-math[data-latex]")
        .ok()
        .and_then(|math| math.as_node().attr_value("data-latex"))
        .or_else(|| {
            drawing
                .select_first(r#"annotation[encoding="application/x-tex"]"#)
                .ok()
                .map(|annotation| annotation.text_contents())
        })
        .or_else(|| {
            drawing
                .attr_value("data-mw")
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
                .and_then(|json| {
                    json.pointer("/body/extsrc")
                        .and_then(|value| value.as_str())
                        .map(str::to_string)
                })
        })
        .or_else(|| script.as_ref().map(NodeRef::text_contents))
        .map(|source| source.trim().to_string())
        .filter(|source| !source.is_empty());
    let display = drawing.attr_value("display").as_deref() == Some("true")
        || drawing.attr_value("display").as_deref() == Some("block")
        || has_class(drawing, "mwe-math-element-block")
        || drawing
            .parent()
            .is_some_and(|parent| has_class(&parent, "katex-display") || has_class(&parent, "MathJax_Display"))
        || script
            .as_ref()
            .and_then(|script| script.attr_value("type"))
            .is_some_and(|kind| kind.contains("mode=display"));
    if let Some(script) = script {
        script.detach();
    }
    let math = if drawing.element_name() == Some("math") {
        drawing.clone()
    } else {
        match drawing.select_first("math") {
            Ok(math) => {
                let math = math.as_node().clone();
                math.detach();
                math
            }
            Err(()) => from_tex(source.as_deref()?, display, tex),
        }
    };
    if let Some(element) = math.as_element() {
        let mut attributes = element.attributes.borrow_mut();
        if display {
            attributes.insert("display", "block".to_string());
        }
        if let Some(source) = source {
            if !attributes.contains("alttext") {
                attributes.insert("alttext", source);
            }
        }
    }
    Some(math)
}

fn has_class(node: &NodeRef, class: &str) -> bool {
    node.attr_value("class")
        .is_some_and(|classes| classes.split_whitespace().any(|name| name == class))
}

fn from_tex(source: &str, display: bool, tex: Option<&LatexToMathML>) -> NodeRef {
    let mode = if display {
        MathDisplay::Block
    } else {
        MathDisplay::Inline
    };
    let converted = tex.and_then(|tex| tex.convert_with_local_state(source, mode).ok());
    let markup = match converted {
        Some(converted) => converted.mathml,
        None => {
            let mut text = String::new();
            escape(source.trim(), &mut text);
            format!("<math><mtext>{text}</mtext></math>")
        }
    };
    let math = parse_html_document(&markup)
        .select_first("math")
        .map(|math| math.as_node().clone())
        .expect("a formula parses to its math element");
    math.detach();
    if let Some(element) = math.as_element() {
        element
            .attributes
            .borrow_mut()
            .insert("alttext", source.trim().to_string());
    }
    math
}

pub(crate) fn formula(math: &NodeRef) -> Option<Inline> {
    let mut mathml = String::new();
    for child in math.children() {
        markup(&child, &mut mathml);
    }
    let text = normalize_text(&text_of(math));
    if mathml.trim().is_empty() || text.is_empty() {
        return None;
    }
    let tex = math
        .attr_value("alttext")
        .or_else(|| {
            math.select_first(r#"annotation[encoding="application/x-tex"]"#)
                .ok()
                .map(|annotation| annotation.text_contents())
        })
        .map(|tex| tex.trim().to_string())
        .unwrap_or_default();
    Some(Inline::Math {
        mathml,
        tex,
        text,
        display: math.attr_value("display").as_deref() == Some("block"),
    })
}

fn is_page_attribute(name: &str) -> bool {
    matches!(
        name,
        "class" | "style" | "id" | "tabindex" | "role" | "href" | "alttext"
    ) || name.starts_with("data-")
        || name.starts_with("aria-")
        || name.starts_with("xmlns")
        || name.starts_with("on")
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn required_arity(name: &str) -> Option<usize> {
    match name {
        "mfrac" | "msub" | "msup" | "munder" | "mover" | "mroot" => Some(2),
        "msubsup" | "munderover" => Some(3),
        _ => None,
    }
}

fn markup(node: &NodeRef, out: &mut String) {
    match node.data() {
        NodeData::Text(text) => escape(&text.borrow(), out),
        NodeData::Element(element) => {
            let name = element.name.local.as_ref();
            match name {
                "annotation" | "annotation-xml" => {}
                "semantics" => {
                    if let Some(first) = node.children().find(|child| child.as_element().is_some()) {
                        markup(&first, out);
                    }
                }
                _ => {
                    if let Some(expected) = required_arity(name) {
                        let children: Vec<NodeRef> =
                            node.children().filter(|child| child.as_element().is_some()).collect();
                        if children.is_empty() {
                            return;
                        }
                        out.push('<');
                        out.push_str(name);
                        for (attribute, value) in element.attributes.borrow().map.iter() {
                            let attribute = attribute.local.as_ref();
                            if !is_page_attribute(attribute) {
                                out.push_str(&format!(" {attribute}=\""));
                                escape(&value.value, out);
                                out.push('"');
                            }
                        }
                        out.push('>');
                        if children.len() <= expected {
                            for child in &children {
                                markup(child, out);
                            }
                            for _ in children.len()..expected {
                                out.push_str("<mrow />");
                            }
                        } else {
                            for child in &children[..expected - 1] {
                                markup(child, out);
                            }
                            out.push_str("<mrow>");
                            for child in &children[expected - 1..] {
                                markup(child, out);
                            }
                            out.push_str("</mrow>");
                        }
                        out.push_str(&format!("</{name}>"));
                        return;
                    }
                    out.push('<');
                    out.push_str(name);
                    for (attribute, value) in element.attributes.borrow().map.iter() {
                        let attribute = attribute.local.as_ref();
                        if !is_page_attribute(attribute) {
                            out.push_str(&format!(" {attribute}=\""));
                            escape(&value.value, out);
                            out.push('"');
                        }
                    }
                    if node.first_child().is_none() {
                        out.push_str(" />");
                    } else {
                        out.push('>');
                        for child in node.children() {
                            markup(&child, out);
                        }
                        out.push_str(&format!("</{name}>"));
                    }
                }
            }
        }
        _ => {}
    }
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
}

fn is_spaced(operator: &str) -> bool {
    matches!(
        operator,
        "=" | "+"
            | "-"
            | "−"
            | "×"
            | "·"
            | "÷"
            | "±"
            | "∓"
            | "<"
            | ">"
            | "≤"
            | "≥"
            | "≠"
            | "≈"
            | "∼"
            | "≡"
            | "≔"
            | "∝"
            | "→"
            | "←"
            | "↦"
            | "⇒"
            | "⇐"
            | "⇔"
            | "⟹"
            | "⟸"
            | "⟺"
            | "∈"
            | "∉"
            | "⊂"
            | "⊆"
            | "⊃"
            | "⊇"
            | "∪"
            | "∩"
            | "∧"
            | "∨"
            | "≪"
            | "≫"
            | "∣"
            | ":="
    )
}

fn text_of(node: &NodeRef) -> String {
    let Some(name) = node.element_name() else {
        return match node.data() {
            NodeData::Text(text) => text.borrow().to_string(),
            _ => String::new(),
        };
    };
    let children: Vec<NodeRef> = node.children().filter(|child| child.as_element().is_some()).collect();
    let part = |index: usize| {
        children
            .get(index)
            .map(text_of)
            .map(|text| normalize_text(&text))
            .unwrap_or_default()
    };
    match name {
        "mi" | "mn" | "mtext" | "ms" => node
            .text_contents()
            .chars()
            .filter(|c| !('\u{FE00}'..='\u{FE0F}').contains(c))
            .collect(),
        "mo" => {
            let operator = node.text_contents().trim().to_string();
            if is_spaced(&operator) {
                format!(" {operator} ")
            } else if operator == "," || operator == ";" {
                format!("{operator} ")
            } else {
                operator
            }
        }
        "mspace" => " ".to_string(),
        "annotation" | "annotation-xml" | "mphantom" | "none" | "mprescripts" => String::new(),
        "semantics" => part(0),
        "msub" | "munder" => format!("{}{}", part(0), script(&part(1), Script::Sub)),
        "msup" => format!("{}{}", part(0), script(&part(1), Script::Super)),
        "mover" => {
            let over = part(1);
            if node.attr_value("accent").as_deref() == Some("true") || over.chars().count() == 1 {
                format!("{}{}", part(0), over)
            } else {
                format!("{}{}", part(0), script(&over, Script::Super))
            }
        }
        "msubsup" | "munderover" => format!(
            "{}{}{}",
            part(0),
            script(&part(1), Script::Sub),
            script(&part(2), Script::Super)
        ),
        "mfrac" => format!("{}/{}", grouped(&part(0)), grouped(&part(1))),
        "msqrt" => {
            let inner: String = children.iter().map(text_of).collect();
            format!("√{}", grouped(&normalize_text(&inner)))
        }
        "mroot" => format!("{}√{}", script(&part(1), Script::Super), grouped(&part(0))),
        "mtable" => children
            .iter()
            .map(|row| normalize_text(&text_of(row)))
            .collect::<Vec<_>>()
            .join("; "),
        "mtr" | "mlabeledtr" => children
            .iter()
            .map(|cell| normalize_text(&text_of(cell)))
            .collect::<Vec<_>>()
            .join(", "),
        _ => children.iter().map(text_of).collect(),
    }
}

fn grouped(text: &str) -> String {
    let single = text.chars().count() <= 1 || !text.chars().any(|c| c.is_whitespace() || "+-−=/,·×".contains(c));
    if single {
        text.to_string()
    } else {
        format!("({text})")
    }
}

enum Script {
    Sub,
    Super,
}

fn script(text: &str, kind: Script) -> String {
    if text.is_empty() {
        return String::new();
    }
    if matches!(kind, Script::Super) && text.chars().all(|c| matches!(c, '′' | '″' | '\'')) {
        return text.to_string();
    }
    let unicode: Option<String> = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match kind {
            Script::Sub => subscript(c),
            Script::Super => superscript(c),
        })
        .collect();
    match unicode {
        Some(unicode) => unicode,
        None => {
            let mark = if matches!(kind, Script::Sub) { '_' } else { '^' };
            format!("{mark}{}", grouped(text))
        }
    }
}

fn subscript(c: char) -> Option<char> {
    Some(match c {
        '0'..='9' => char::from_u32('₀' as u32 + (c as u32 - '0' as u32))?,
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        _ => return None,
    })
}

fn superscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4'..='9' => char::from_u32('⁴' as u32 + (c as u32 - '4' as u32))?,
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        'T' => 'ᵀ',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(address: &str) -> String {
        let name = address.replace("://", "_").replace(['.', '-', '/'], "_");
        let path = format!("{}/formulas/{}.html", env!("READKNIT_FIXTURES"), name);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("No note {}: {}", path, e))
    }

    fn formulas(html: &str) -> (Vec<NodeRef>, NodeRef) {
        let page = parse_html_document(&with_formulas_as_mathml(html));
        (elements(&page, "math"), page)
    }

    fn attribute(node: &NodeRef, name: &str) -> String {
        node.attr_value(name).unwrap_or_default()
    }

    #[test]
    fn mathjax_4_formulas_are_made_mathml_from_their_tex() {
        let html = note("https://notes.example/posts/splitting-a-batch");
        let written: Vec<String> = elements(&parse_html_document(&html), "mjx-math[data-latex]")
            .iter()
            .map(|math| attribute(math, "data-latex"))
            .collect();
        let (maths, page) = formulas(&html);
        assert_eq!(written.len(), 41);
        assert_eq!(
            maths.iter().map(|math| attribute(math, "alttext")).collect::<Vec<_>>(),
            written
        );
        let as_source: Vec<String> = maths
            .iter()
            .filter(|math| {
                math.select_first("mtext")
                    .is_ok_and(|text| text.text_contents() == attribute(math, "alttext"))
            })
            .map(|math| attribute(math, "alttext"))
            .collect();
        assert!(as_source.is_empty(), "{:?}", as_source);
        assert_eq!(
            maths
                .iter()
                .filter(|math| attribute(math, "display") == "block")
                .count(),
            3
        );
        assert!(elements(&page, "mjx-container, mjx-math, mjx-speech").is_empty());
    }

    #[test]
    fn mathjax_3_formulas_keep_their_own_mathml() {
        let (maths, page) = formulas(&note("https://notes.example/posts/scoring-attention"));
        assert_eq!(maths.len(), 6);
        assert!(elements(&page, "mjx-container, mjx-math").is_empty());
        assert!(maths.iter().all(|math| math.select_first("mi, mn").is_ok()));
    }

    #[test]
    fn mathjax_2_formulas_keep_their_mathml_and_their_tex() {
        let html = note("https://notes.example/posts/inside-a-recurrent-cell");
        let written: Vec<String> = elements(&parse_html_document(&html), r#"script[type^="math/tex"]"#)
            .iter()
            .map(|script| script.text_contents().trim().to_string())
            .collect();
        let (maths, page) = formulas(&html);
        assert_eq!(written.len(), 7);
        assert_eq!(
            maths.iter().map(|math| attribute(math, "alttext")).collect::<Vec<_>>(),
            written
        );
        assert!(elements(&page, r#"script[type^="math/tex"], .MathJax_Preview, .MathJax, nobr"#).is_empty());
    }

    #[test]
    fn katex_formulas_keep_their_mathml_and_their_tex() {
        let (maths, page) = formulas(&note("https://notes.example/posts/a-note-on-variance"));
        assert_eq!(maths.len(), 5);
        assert_eq!(attribute(&maths[1], "alttext"), r"\mu");
        assert_eq!(
            maths
                .iter()
                .filter(|math| attribute(math, "display") == "block")
                .count(),
            2
        );
        assert!(elements(&page, ".katex, .katex-html").is_empty());
    }

    #[test]
    fn wikipedia_formulas_are_their_hidden_mathml_in_place_of_their_pictures() {
        let (maths, page) = formulas(&note("https://notes.example/wiki/Harmonic_mean"));
        assert_eq!(maths.len(), 10);
        assert!(attribute(&maths[0], "alttext").starts_with(r"{\displaystyle"));
        assert!(elements(&page, ".mwe-math-element, img[class*=mwe-math-fallback]").is_empty());
    }

    #[test]
    fn direct_mwe_math_elements_stay_in_the_document() {
        let html = r#"<p>Function <math class="mwe-math-element mwe-math-element-inline" xmlns="http://www.w3.org/1998/Math/MathML" data-mw='{"body":{"extsrc":"f(x)"}}'><mrow><mi>f</mi><mo>(</mo><mi>x</mi><mo>)</mo></mrow></math> and <math class="mwe-math-element mwe-math-element-block" xmlns="http://www.w3.org/1998/Math/MathML"><mrow><mi>y</mi></mrow></math></p>"#;
        let (maths, _) = formulas(html);
        assert_eq!(maths.len(), 2);
        assert_eq!(attribute(&maths[0], "alttext"), "f(x)");
        assert_eq!(attribute(&maths[1], "display"), "block");
    }

    fn formula_of_tex(source: &str, display: bool) -> Inline {
        let tex = LatexToMathML::new(MathCoreConfig::default(), vec![]).unwrap();
        formula(&from_tex(source, display, Some(&tex))).unwrap()
    }

    #[test]
    fn a_formula_is_its_mathml_its_tex_and_its_nearest_text() {
        let Inline::Math {
            mathml,
            tex,
            text,
            display,
        } = formula_of_tex("E_0", false)
        else {
            panic!("not a formula")
        };
        assert_eq!(mathml, "<msub><mi>E</mi><mn>0</mn></msub>");
        assert_eq!((tex.as_str(), text.as_str(), display), ("E_0", "E₀", false));
    }

    #[test]
    fn the_nearest_text_writes_scripts_fractions_and_roots_as_they_read() {
        let texts: Vec<String> = [
            r"x^2 + y^{n} = z_{i+1}",
            r"\frac{b_i}{\beta_c} + \epsilon_i",
            r"\sqrt{a + b} \sim \mathcal{N}(0, \sigma_c^2)",
            r"A^T",
        ]
        .iter()
        .map(|source| match formula_of_tex(source, false) {
            Inline::Math { text, .. } => text,
            _ => panic!("not a formula"),
        })
        .collect();
        assert_eq!(texts, ["x² + yⁿ = zᵢ₊₁", "bᵢ/β_c + ϵᵢ", "√(a + b) ∼ 𝒩(0, σ_c²)", "Aᵀ"]);
    }

    #[test]
    fn incomplete_fixed_arity_mathml_is_padded_for_valid_output() {
        let page = parse_html_document(
            r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mfrac><mrow><mi>ω</mi></mrow></mfrac></math>"#,
        );
        let math = page.select_first("math").unwrap();
        let Some(Inline::Math { mathml, .. }) = formula(math.as_node()) else {
            panic!("expected formula");
        };
        assert_eq!(mathml, "<mfrac><mrow><mi>ω</mi></mrow><mrow /></mfrac>");
    }
}
