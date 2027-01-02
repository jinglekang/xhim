use super::*;
use cpui::{Context, MotionEffect, Offscreen};
use std::path::Path;
use xhim_core::words::Personal;

struct Screen {
    ctx: Context,
    canvas: Offscreen,
    app: Words,
}

impl Screen {
    fn open(root: &Path) -> Self {
        let mut window = Self {
            ctx: Context::new(
                crate::palette::theme().with_motion_effect(MotionEffect::Popup, false),
            ),
            canvas: Offscreen::new(640., 460., 1.).unwrap(),
            app: Words::new(WordBook::open(root)),
        };
        window.draw();
        window
    }

    fn draw(&mut self) {
        for _ in 0..2 {
            assert!(
                !self
                    .ctx
                    .frame(&mut self.canvas, &mut self.app)
                    .request_close
            );
        }
    }

    fn click(&mut self, label: &str) {
        let tree = self.ctx.accessibility();
        let rect = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing {label}"))
            .1
            .bounds()
            .unwrap();
        assert!(
            rect.x0 >= 0. && rect.y0 >= 0. && rect.x1 <= 640. && rect.y1 <= 460.,
            "clipped {label}"
        );
        self.ctx.input.pointer = Some((
            ((rect.x0 + rect.x1) / 2.) as f32,
            ((rect.y0 + rect.y1) / 2.) as f32,
        ));
        self.ctx.input.pressed = true;
        self.ctx.frame(&mut self.canvas, &mut self.app);
        self.ctx.input.released = true;
        self.draw();
    }
}

#[test]
fn edit_a_learned_word_search_and_cancel_before_removing() {
    let dir = tempfile::tempdir().unwrap();
    let ime = Personal::open(dir.path()).unwrap();
    for n in 0..100 {
        ime.learn(&format!("a{n}"), "其他词").unwrap();
    }
    ime.learn("xkhe", "行鹤").unwrap();
    let mut window = Screen::open(dir.path());
    window.click("搜索按键或词条内容");
    window.ctx.input.text.push_str("XKHE");
    window.draw();
    window.click("编辑");
    window.click("词条内容");
    window.ctx.input.push_shortcut(cpui::Shortcut::command('a'));
    window.draw();
    window.ctx.input.text.push_str("行鹤输入法");
    window.draw();
    window.click("保存");
    let words = ime.refresh().unwrap();
    assert_eq!(words.get("xkhe")[0].text, "行鹤输入法");
    assert!(!words.get("xkhe")[0].learned);
    window.click("删除词条");
    window.ctx.input.push_key(Key::Escape);
    window.draw();
    assert_eq!(ime.refresh().unwrap(), words);
    window.click("删除词条");
    window.click("删除");
    let after = ime.refresh().unwrap();
    assert_eq!(after.iter().count(), 100);
    assert!(after.get("xkhe").is_empty());
    window.click("清空搜索");
    assert!(
        window
            .ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("编辑"))
    );
    window.ctx.input.push_key(Key::Escape);
    assert!(
        window
            .ctx
            .frame(&mut window.canvas, &mut window.app)
            .request_close
    );
}

#[test]
fn editing_and_deleting_a_filtered_row_leave_same_code_siblings_intact() {
    let dir = tempfile::tempdir().unwrap();
    let ime = Personal::open(dir.path()).unwrap();
    ime.learn("lina", "丽娜").unwrap();
    ime.learn("lina", "Lina").unwrap();
    ime.learn("lina", "莉娜").unwrap();
    let mut window = Screen::open(dir.path());
    window.click("搜索按键或词条内容");
    window.ctx.input.text.push('莉');
    window.draw();
    window.click("编辑");
    window.click("词条内容");
    window.ctx.input.push_shortcut(cpui::Shortcut::command('a'));
    window.draw();
    window.ctx.input.text.push_str("莉纳");
    window.draw();
    window.click("保存");
    let words = ime.refresh().unwrap();
    assert_eq!(words.get("lina").len(), 3);
    assert!(words.find("lina", "莉娜").is_none());
    assert!(!words.find("lina", "莉纳").unwrap().1.learned);
    window.click("删除词条");
    window.click("删除");
    let words = ime.refresh().unwrap();
    assert_eq!(words.get("lina").len(), 2);
    assert!(words.find("lina", "丽娜").unwrap().1.learned);
    assert!(words.find("lina", "Lina").unwrap().1.learned);
}

#[test]
fn add_and_reject_a_stale_edit() {
    let dir = tempfile::tempdir().unwrap();
    let ime = Personal::open(dir.path()).unwrap();
    let mut window = Screen::open(dir.path());
    window.click("新增词条");
    window.ctx.input.text.push_str("XH");
    window.draw();
    window.ctx.input.push_key(Key::Enter);
    window.draw();
    window.ctx.input.text.push_str("行鹤");
    window.draw();
    window.click("保存");
    let words = ime.refresh().unwrap();
    assert_eq!(words.get("xh")[0].text, "行鹤");
    window.click("编辑");
    ime.save(&words, Some(("xh", "行鹤")), "xh", "行鹤双拼")
        .unwrap();
    let book = window.app.book.as_ref().unwrap();
    assert_eq!(
        book.personal.refresh().unwrap().get("xh")[0].text,
        "行鹤双拼"
    );
    window.draw();
    window.click("保存");
    assert_eq!(ime.refresh().unwrap().get("xh")[0].text, "行鹤双拼");
    window.click("取消");
}

#[test]
fn corrupt_database_offers_retry_without_showing_or_overwriting_its_contents() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("user.db");
    std::fs::write(&db, "private-content").unwrap();
    let window = Screen::open(dir.path());
    let tree = window.ctx.accessibility();
    assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some("重试")));
    assert!(
        tree.nodes
            .iter()
            .all(|(_, n)| !n.label().unwrap_or("").contains("private-content"))
    );
    assert_eq!(std::fs::read_to_string(db).unwrap(), "private-content");
}

#[test]
fn learning_across_clients_respects_pins_and_detects_stale_edits() {
    let dir = tempfile::tempdir().unwrap();
    let other = Personal::open(dir.path()).unwrap();
    let mut editor = WordBook::open(dir.path()).unwrap();
    assert!(other.learn("xkhe", "行鹤").unwrap());
    assert!(!other.learn("xkhe", "行鹤").unwrap());
    // The editor was open before the IME created the first entry.
    editor.save_word(None, "ai", "AI").unwrap();
    assert!(editor.words.get("xkhe")[0].learned);
    assert!(other.learn("ai", "爱").unwrap());
    assert!(other.learn("xkhe", "星鹤").unwrap());
    editor.words = editor.personal.refresh().unwrap();
    assert_eq!(
        editor.find_words("xkhe"),
        [("xkhe", "行鹤"), ("xkhe", "星鹤")]
    );
    let stale = editor.words.clone();
    editor
        .save_word(Some(("xkhe", "行鹤")), "xkhe", "行鹤")
        .unwrap();
    assert!(other.remove(&stale, "xkhe", "行鹤").is_err());
    assert!(!other.learn("xkhe", "行鹤").unwrap());
    editor.remove_word("xkhe", "星鹤").unwrap();
    let words = other.refresh().unwrap();
    assert_eq!(words.get("ai").len(), 2);
    assert!(!words.find("ai", "AI").unwrap().1.learned);
    assert!(words.find("ai", "爱").unwrap().1.learned);
    assert_eq!(words.get("xkhe").len(), 1);
    assert!(!words.find("xkhe", "行鹤").unwrap().1.learned);
}

#[test]
fn existing_words_can_be_found_renamed_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let load = || WordBook::open(dir.path()).unwrap();
    let mut store = load();
    store.save_word(None, "XH", "行鹤").unwrap();
    store.save_word(None, "ml", "Machine Learning").unwrap();
    store.save_word(None, "XHIM", "行鹤输入法").unwrap();
    assert_eq!(
        store.find_words(" XH "),
        [("xh", "行鹤"), ("xhim", "行鹤输入法")]
    );
    assert_eq!(store.find_words("行鹤").len(), 2);
    assert_eq!(store.find_words("learning"), [("ml", "Machine Learning")]);
    assert!(store.find_words("不存在").is_empty());
    assert_eq!(store.find_words("").len(), 3);
    let before = load().words;
    assert!(store.save_word(None, "xh", "行鹤").is_err());
    assert!(
        store
            .save_word(Some(("ml", "Machine Learning")), "Xh", "行鹤")
            .is_err()
    );
    assert!(
        store
            .save_word(Some(("ml", "Machine Learning")), "ml", " ")
            .is_err()
    );
    assert!(
        store
            .save_word(Some(("ml", "Machine Learning")), "x,h", "标点")
            .is_err()
    );
    assert!(
        store
            .save_word(Some(("ml", "Machine Learning")), "x", "换\n行")
            .is_err()
    );
    assert!(store.remove_word("missing", "不存在").is_err());
    assert_eq!(before, load().words);
    assert_eq!(store.words, load().words);
    store
        .save_word(Some(("xh", "行鹤")), "XH2", "行鹤双拼")
        .unwrap();
    assert_eq!(
        load().find_words("xh"),
        [("xh2", "行鹤双拼"), ("xhim", "行鹤输入法")]
    );
    store.remove_word("xh2", "行鹤双拼").unwrap();
    assert_eq!(load().find_words("xh"), [("xhim", "行鹤输入法")]);
}

#[test]
fn render_scenarios() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = WordBook::open(dir.path()).unwrap();
    for (k, text) in [
        ("buzdxm", "不在线"),
        ("dvvhqkdj", "对账清单"),
        ("gsdj", "工单"),
        ("rftm", "人天"),
        ("weixnuurufa", "微信输入法"),
        ("xkhe", "行鹤"),
        ("yuqici", "语气词"),
    ] {
        book.save_word(None, k, text).unwrap();
    }
    let mut page = crate::window::Page {
        title: "行鹤自定义词",
        content: Box::new(Words::new(Ok(book))),
    };
    let mut ctx =
        Context::new(crate::palette::theme().with_motion_effect(MotionEffect::Feedback, false));
    let mut canvas = Offscreen::new(642., 510., 1.).unwrap();
    for _ in 0..2 {
        ctx.frame(&mut canvas, &mut page);
    }
    let tree = ctx.accessibility();
    let rect = |label| {
        tree.nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap()
            .1
            .bounds()
            .unwrap()
    };
    let edit = rect("编辑");
    let delete = rect("删除词条");
    assert!(edit.x1 < delete.x0 && delete.x1 <= 642.);
    assert_eq!((edit.y0, edit.y1), (delete.y0, delete.y1));

    if let Some(dir) = std::env::var_os("XHIM_SNAPSHOTS") {
        ctx.input.pointer = Some((
            ((delete.x0 + delete.x1) / 2.) as f32,
            ((delete.y0 + delete.y1) / 2.) as f32,
        ));
        for _ in 0..2 {
            ctx.frame(&mut canvas, &mut page);
        }
        let pixels: Vec<_> = canvas
            .snapshot()
            .pixels
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        std::fs::write(Path::new(&dir).join("words-642-510.bgra"), pixels).unwrap();
    }
}
