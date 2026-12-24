#![forbid(unsafe_code)]

use rune::{Color, Cx, El, Env, Runtime, col, row, text};
use rune_kit::Kit;

use super::*;
use crate::custom::spec::{Change, UiDoc};
use crate::ui::theme::t3_kit;

fn look(patch: &str) -> Look {
    let change = Change::parse(patch).expect("parses");
    Look::new(change.apply_to(&UiDoc::default()).expect("applies").spec)
}

fn dressed(look: &Look, root: El) -> El {
    let k = t3_kit(true);
    let mut root = look.dress_part(root, None, &[], &k);
    look.move_across(&mut root);
    root
}

fn letters(names: &str) -> El {
    row().key("list").children(names.chars().map(|n| row().key(n.to_string())))
}

fn order(e: &El) -> String {
    e.all_children().filter_map(|c| c.key.as_deref()).collect()
}

fn moved(from: &str, place: &str, to: &str) -> String {
    let look = look(&format!(r#"{{"rules":{{"m":{{"match":"{from}","move":{{"{place}":"{to}"}}}}}}}}"#));
    order(&dressed(&look, letters("abcd")))
}

#[test]
fn an_element_goes_right_where_it_is_told_to() {
    assert_eq!(moved("a", "before", "d"), "bcad");
    assert_eq!(moved("a", "after", "d"), "bcda");
    assert_eq!(moved("d", "before", "a"), "dabc");
    assert_eq!(moved("d", "after", "a"), "adbc");
    assert_eq!(moved("b", "first", "list"), "bacd");
    assert_eq!(moved("b", "last", "list"), "acdb");
    assert_eq!(moved("b", "after", "a"), "abcd", "it is there already");
    assert_eq!(moved("nothing", "before", "a"), "abcd");
    assert_eq!(moved("a", "before", "nothing"), "abcd");
}

#[test]
fn an_element_moves_into_and_out_of_others_but_never_into_itself() {
    let tree = || col().key("root").child(letters("ab").key("one")).child(letters("cd").key("two"));
    let out = dressed(&look(r#"{"rules":{"m":{"match":"a","move":{"last":"two"}}}}"#), tree());
    assert_eq!((order(&out.children[0]), order(&out.children[1])), ("b".into(), "cda".into()));
    let out = dressed(&look(r#"{"rules":{"m":{"match":"one","move":{"after":"c"}}}}"#), tree());
    assert_eq!(order(&out), "two");
    assert_eq!(order(&out.children[0]), "coned");
    let out = dressed(&look(r#"{"rules":{"m":{"match":"one","move":{"after":"a"}}}}"#), tree());
    assert_eq!(order(&out), "onetwo");
}

#[test]
fn later_rules_win_and_words_follow_their_container() {
    let look = look(
        r##"{"rules":{
            "a":{"match":"box","set":{"color":"#ff0000","size":20,"fill":"#000011"}},
            "b":{"match":"box","set":{"fill":"#000022"}},
            "c":{"match":"small","set":{"size":9}},
            "d":{"match":{"within":"box","text":"Delete*"},"set":{"uppercase":true}},
            "e":{"match":"reply","set":{"scale":1.5}}}}"##,
    );
    let out = dressed(
        &look,
        row()
            .key("box")
            .child(text("Big"))
            .child(row().child(text("Little").key("small")))
            .child(text("Delete all")),
    );
    assert_eq!(out.vis.fill, Color::srgb(0x000022));
    let font = |e: &El| e.text.as_ref().unwrap().style;
    assert_eq!(font(&out.children[0]).size, 20.0);
    assert_eq!(font(&out.children[1].children[0]).size, 9.0);
    assert_eq!(words_in(&out.children[2]), Some("DELETE ALL"));
    assert_eq!(words_in(&out.children[0]), Some("Big"));

    let k = t3_kit(true);
    let reply = || col().key("reply").child(text("Title").font(k.ty.ui)).child(text("Words").font(k.ty.small));
    let (was, now) = (reply(), dressed(&look, reply()));
    for (was, now) in was.children.iter().zip(&now.children) {
        assert_eq!(font(now).size, font(was).size * 1.5, "in proportion");
        assert_eq!(font(now).line_height, font(was).line_height * 1.5);
    }
}

#[test]
fn what_is_protected_stays_as_it_is_wherever_it_is() {
    let look = look(
        r##"{"rules":{
            "a":{"match":{"role":"group"},"set":{"hide":true}},
            "b":{"match":"outer","set":{"color":"#ff0000","opacity":0,"w":10,"text":"Yes","hide":true}},
            "c":{"match":{"text":"*"},"set":{"text":"Yes"}}}}"##,
    );
    let ask = || row().key("request/1").child(text("Run rm -rf?"));
    let out = dressed(&look, col().key("outer").w(300.0).child(ask()).child(row().key("other")));
    assert_eq!(order(&out), "request/1", "only what asks nothing is gone");
    assert_eq!(words_in(&out.children[0].children[0]), Some("Run rm -rf?"));
    assert_eq!(out.vis.opacity, 1.0);
    assert_eq!(format!("{:?}", out.style), format!("{:?}", col().key("outer").w(300.0).style));
}

#[test]
fn a_memoized_part_follows_the_look() {
    struct App {
        look: Rc<Look>,
        built: Cell<u32>,
    }
    fn view(s: &App, _: &mut Cx<App>) -> El {
        let k: Kit = s.look.kit(true);
        REV.set(s.look.rev);
        ACTIVE.with_borrow_mut(|active| *active = Some((Rc::clone(&s.look), k)));
        col().w_full().child(memo("part", 1, || {
            s.built.set(s.built.get() + 1);
            col().child(row().key("inner").w(40.0).h(20.0))
        }))
    }
    let app = App { look: Rc::new(Look::plain()), built: Cell::new(0) };
    let mut rt = Runtime::new(app, view, (200.0, 100.0), Env::new(true, 1.0));
    let width = |rt: &Runtime<App>| {
        rt.elements().iter().find(|e| e.key.as_deref() == Some("inner")).map(|e| e.rect[2])
    };
    rt.frame(0.0);
    assert_eq!(width(&rt), Some(40.0));
    rt.update(|s, _| {
        s.look = Rc::new(look(r#"{"rules":{"w":{"match":"inner","set":{"w":90}}}}"#));
    });
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(width(&rt), Some(90.0));
    rt.update(|s, _| s.look = Rc::new(look(r#"{"rules":{"w":{"match":"inner","set":{"hide":true}}}}"#)));
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(width(&rt), None);
}
