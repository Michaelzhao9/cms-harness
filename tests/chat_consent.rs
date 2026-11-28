//! What counts as the admin's own words: a whole sentence, or a clause between commas, of something they typed in
//! this conversation. Nothing else does.

use cms_harness::chat::{approves, said, TurnMark};

fn typed(texts: &[&str]) -> Vec<TurnMark> {
    texts.iter().map(|t| TurnMark { text: t.to_string(), typed: true, ..Default::default() }).collect()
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

#[test]
fn what_the_admin_did_not_type_never_counts() {
    // A routine's instruction is the first message of its run, written when it was set, often by the assistant.
    let run = vec![TurnMark { text: "汇总昨天的订单，做完直接发布".into(), typed: false, ..Default::default() }];
    assert!(!said(&run, "做完直接发布"));
}

#[test]
fn only_words_that_say_to_publish_approve_publishing() {
    for yes in ["做完直接发布", "改完就上线吧", "可以直接发布了", "publish when done"] {
        assert!(approves(yes), "{yes}");
    }
    for no in ["帮我加一条新闻", "先别直接发布", "不要发布", "暂时不上线", "发布前给我看看", "don't publish yet", "标题改成「秋季招生」"] {
        assert!(!approves(no), "{no}");
    }
}
