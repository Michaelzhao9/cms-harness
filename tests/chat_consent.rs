//! What counts as the admin's own words: a whole sentence, or a clause between commas, of something they typed in
//! this conversation. Nothing else does.

use cms_harness::chat::{said, TurnMark};

fn typed(texts: &[&str]) -> Vec<TurnMark> {
    texts.iter().map(|t| TurnMark { text: t.to_string(), ..Default::default() }).collect()
}

#[test]
fn a_clause_or_a_sentence_of_what_the_admin_typed_counts() {
    let turns = typed(&["帮我加一个新闻页，做完直接发布。", "标题改成「秋季招生」"]);
    assert!(said(&turns, "做完直接发布"));
    assert!(said(&turns, "做完直接发布。"), "punctuation around it does not matter");
    assert!(said(&turns, "帮我加一个新闻页，做完直接发布"), "the whole sentence");
    assert!(said(&turns, " 标题改成「秋季招生」 "));
}

#[test]
fn a_piece_of_a_clause_or_something_never_typed_does_not() {
    let turns = typed(&["帮我加一个新闻页，做完直接发布。", "先别直接发布，我看看"]);
    assert!(!said(&turns, "直接发布"), "only part of a clause");
    assert!(!said(&turns, "做完都直接发布"), "not what was typed");
    assert!(!said(&turns, ""));
    assert!(!said(&typed(&[]), "做完直接发布"));
}
