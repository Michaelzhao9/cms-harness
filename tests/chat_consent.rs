//! What counts as the admin's own words: a whole sentence, or a clause between commas, of something they typed in
//! this conversation. Nothing else does.

use cms_harness::chat::{approved, approves, said, TurnMark};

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
    for yes in ["发布吧", "好了可以上线", "just publish it", "go ahead and publish"] {
        assert!(approves(yes), "{yes}");
    }
    // The word alone, inside another word or about something else, is a mention, not a go-ahead.
    for no in ["发布会的新闻稿改一下", "新品上线的文章润色一下", "把发布时间那一栏去掉", "fix the publisher's name", "show what was published last week", "发布记录在哪里看"] {
        assert!(!approves(no), "{no}");
    }
    for no in ["帮我加一条新闻", "先别直接发布", "不要发布", "暂时不上线", "发布前给我看看", "don't publish yet", "标题改成「秋季招生」"] {
        assert!(!approves(no), "{no}");
    }
}

#[test]
fn a_refusal_a_question_a_condition_or_another_subject_is_no_approval() {
    for no in ["禁止直接发布", "审核通过后可以发布", "明天再上线吧", "可以发布吗", "can't publish it yet", "把标题改成新品马上上线", "when to publish", "发布了"] {
        assert!(!approves(no), "{no}");
    }
    for yes in ["发布", "go live", "做完后直接发布", "改好了就发布吧", "you can publish it now", "publish it when you're done"] {
        assert!(approves(yes), "{yes}");
    }
}

#[test]
fn the_rest_of_the_sentence_can_hold_the_approval_back() {
    assert!(approved(&typed(&["帮我加一个新闻页，做完直接发布。"]), "做完直接发布"));
    assert!(approved(&typed(&["发布吧"]), "发布吧"));
    for held in ["老板同意的话，就可以发布", "等我看过，可以发布", "如果没有错别字，直接发布", "if the boss agrees, publish it"] {
        let quote = held.rsplit(['，', ',']).next().unwrap().trim();
        assert!(said(&typed(&[held]), quote) && approves(quote), "{held}: the clause alone reads as a go-ahead");
        assert!(!approved(&typed(&[held]), quote), "{held}");
    }
    // A sentence of its own is judged on its own.
    assert!(approved(&typed(&["先别动导航。做完直接发布"]), "做完直接发布"));
    assert!(!approved(&typed(&["做完可以直接发布？"]), "做完可以直接发布"), "a question");
}
