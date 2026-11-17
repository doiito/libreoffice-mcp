mod common;
use common::*;
use docx_template::{FillOptions, TemplateValue, fill_template, fill_template_values};
use proptest::prelude::*;
use std::collections::BTreeMap;

fn safe_char() -> impl Strategy<Value = char> {
    any::<char>().prop_filter("XML legal scalar excluding CR normalization", |c| matches!(c, '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn arbitrary_unicode_scalar_run_splits_preserve_visible_text(
        cuts in prop::collection::vec(0usize..100, 0..32),
        value in prop::collection::vec(safe_char(), 0..40)
    ) {
        let tag: Vec<_> = "{{客户.名称}}".chars().collect();
        let mut cuts: Vec<_> = cuts.into_iter().map(|n| n % (tag.len() + 1)).collect();
        cuts.extend([0, tag.len()]); cuts.sort();
        let mut body = "<w:p><w:pPr><w:jc w:val='left'/></w:pPr><w:r><w:t>前缀：</w:t></w:r>".to_owned();
        for pair in cuts.windows(2) {
            let text: String = tag[pair[0]..pair[1]].iter().collect();
            body.push_str(&format!("<w:r><w:rPr><w:rFonts w:eastAsia='宋体'/></w:rPr><w:t>{}</w:t></w:r>", escape(&text)));
        }
        body.push_str("<w:r><w:t>；后缀</w:t></w:r></w:p>");
        let input = doc(&body);
        let value: String = value.into_iter().collect();
        let result = fill_template(&input, &BTreeMap::from([("客户.名称".into(), value.clone())]), &FillOptions::default()).unwrap();
        let output = unzip(result.bytes.as_ref().unwrap());
        prop_assert_eq!(visible(&output["word/document.xml"]), format!("前缀：{value}；后缀"));
        let before = unzip(&input);
        for name in before.keys().filter(|n| n.as_str() != "word/document.xml") {
            prop_assert_eq!(&output[name], &before[name]);
        }
        // All original character style elements remain exact, even in emptied runs.
        let xml = std::str::from_utf8(&output["word/document.xml"]).unwrap();
        prop_assert_eq!(xml.matches("<w:rFonts w:eastAsia='宋体'/>").count(), cuts.len() - 1);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn arbitrary_cdata_boundaries_and_multiline_values_have_an_independent_text_oracle(
        switches in prop::collection::vec(any::<bool>(), 12..24),
        value in prop::collection::vec(safe_char(), 0..30),
    ) {
        let mut content=String::new();
        for (i,c) in "前缀：{{客户.名称}}；后缀".chars().enumerate() {
            if switches[i%switches.len()] {content.push_str(&format!("<![CDATA[{c}]]>"));}
            else {content.push_str(&format!("&#{};",c as u32));}
        }
        let input=doc(&format!("<w:p><w:r><w:t>{content}</w:t></w:r></w:p>"));
        let value:String=value.into_iter().collect();
        let result=fill_template(&input,&BTreeMap::from([("客户.名称".into(),value.clone())]),&FillOptions::default()).unwrap();
        prop_assert_eq!(visible(&unzip(result.bytes.as_ref().unwrap())["word/document.xml"]),format!("前缀：{value}；后缀"));
    }
    #[test]
    fn text_lines_inherit_properties_and_never_repeat_surrounding_text(
        lines in prop::collection::vec(prop::collection::vec(safe_char(),0..15),0..8)
    ) {
        let lines:Vec<String>=lines.into_iter().map(|v| v.into_iter().collect()).collect();
        let input=doc("<w:p><w:pPr><w:pStyle w:val='Body'/></w:pPr><w:r><w:t>前{{x}}后</w:t></w:r></w:p>");
        let values=BTreeMap::from([("x".into(),TemplateValue::TextLines(lines.clone()))]);
        let result=fill_template_values(&input,&values,&FillOptions::default()).unwrap();
        let output=unzip(result.bytes.as_ref().unwrap());let text=std::str::from_utf8(&output["word/document.xml"]).unwrap();
        let document=roxmltree::Document::parse(text).unwrap();
        let paragraphs:Vec<_>=document.descendants().filter(|n| n.has_tag_name((W,"p"))).collect();
        let actual:Vec<String>=paragraphs.iter().map(|p| p.descendants().filter(|n| n.has_tag_name((W,"t"))).filter_map(|n| n.text()).collect()).collect();
        let mut expected=if lines.is_empty() {vec![String::new()]}else {lines};
        expected[0].insert(0,'前');expected.last_mut().unwrap().push('后');
        prop_assert_eq!(actual,&expected[..]);
        prop_assert_eq!(paragraphs.len(),text.matches("<w:pPr><w:pStyle w:val='Body'/></w:pPr>").count());
    }
}
