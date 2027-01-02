// Loaded only in an isolated fcitx5 process during Linux packaging.
#include <fcitx-config/configuration.h>
#include <fcitx-config/iniparser.h>
#include <fcitx-utils/event.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#if __has_include(<fcitx/candidateaction.h>)
#include <fcitx/candidateaction.h>
#endif
#include <fcitx/candidatelist.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputmethodentry.h>
#include <fcitx/inputmethodmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/surroundingtext.h>

#include <algorithm>
#include <cassert>
#include <cstdlib>
#include <iostream>
#include <initializer_list>
#include <source_location>
#include <string_view>
#include <vector>

namespace {
using namespace fcitx;

class Editor final : public InputContext {
public:
    explicit Editor(Instance &instance) : InputContext(instance.inputContextManager()) {
        created();
        focusIn();
        instance.setCurrentInputMethod(this, "xhim", true);
        assert(instance.inputMethodEngine(this) == instance.inputMethodEngine("xhim"));
    }
    ~Editor() override { destroy(); }
    const char *frontend() const override { return "xhim-test"; }
    std::string committed;
    Text reportedPreedit;
    void commitStringImpl(const std::string &text) override { committed += text; }
    void deleteSurroundingTextImpl(int, unsigned int) override {
        assert(false && "unexpected surrounding text deletion");
    }
    void forwardKeyImpl(const ForwardKeyEvent &) override {
        assert(false && "unexpected forwarded key");
    }
    void updatePreeditImpl() override {
        reportedPreedit = inputPanel().clientPreedit();
        const auto text = reportedPreedit.toString();
        const auto cursor = reportedPreedit.cursor();
        assert(utf8::validate(text));
        assert(cursor == -1 ||
               (cursor >= 0 && static_cast<size_t>(cursor) <= text.size() &&
                utf8::validate(text.substr(0, cursor))));
        for (size_t i = 0; i < reportedPreedit.size(); ++i) {
            assert(utf8::validate(reportedPreedit.stringAt(i)));
        }
    }

    bool send(KeySym sym, KeyStates states = KeyStates(), bool release = false) {
        KeyEvent event(this, Key(sym, states), release);
        return keyEvent(event);
    }
    void type(const std::string &text) {
        for (char ch : text) {
            assert(send(static_cast<KeySym>(ch)));
        }
    }
    auto list() { return inputPanel().candidateList(); }
    auto preedit() { return reportedPreedit.toString(); }
    void expect(const std::string &text,
                std::source_location where = std::source_location::current()) {
        if (committed != text || list() || !preedit().empty() ||
            !inputPanel().preedit().empty()) {
            std::cerr << "XHIM failed at tests.cpp:" << where.line() << std::endl;
            std::abort();
        }
        committed.clear();
    }
    void click(const std::string &text) {
        auto rows = list();
        auto *all = rows->toBulk();
        for (int i = 0; i < all->totalSize(); ++i) {
            auto &word = all->candidateFromAll(i);
            if (word.text().toString() == text) {
                word.select(this);
                return;
            }
        }
        assert(false && "missing candidate");
    }
};

void sameCodeWords(Instance &instance) {
    Editor ic(instance);
    // The package check verifies that Space did not add this default.
    ic.type("world ");
    ic.expect("world");
    ic.type("lina");
    ic.click("丽");
    ic.click("娜");
    ic.expect("丽娜");
    ic.type("Lina");
    assert(ic.send(FcitxKey_Return));
    ic.expect("Lina");
    ic.type("lina");
    assert(ic.list()->candidate(0).text().toString() == "丽娜");
    assert(ic.list()->candidate(1).text().toString() == "Lina");
    ic.click("Lina");
    ic.expect("Lina");
    ic.type("lina");
    assert(ic.list()->candidate(0).text().toString() == "Lina");
    assert(ic.list()->candidate(1).text().toString() == "丽娜");
    ic.click("莉");
    ic.click("娜");
    ic.expect("莉娜");
    ic.type("lina");
    assert(ic.list()->candidate(0).text().toString() == "Lina");
    assert(ic.list()->candidate(1).text().toString() == "丽娜");
    assert(ic.list()->candidate(2).text().toString() == "莉娜");
    assert(ic.send(FcitxKey_Escape));
    ic.expect("");
}

void checkVersion(Editor &ic) {
    ic.type("xhimver");
    const auto list = ic.list();
    assert(list && list->size() == 2 && list->toBulk()->totalSize() == 2);
    assert(list->candidate(0).text().toString().starts_with("行鹤 "));
    assert(list->candidate(1).text().toString().starts_with("模型 "));
}

#if __has_include(<fcitx/candidateaction.h>)
void checkRemoval(Editor &ic) {
    ic.type("xkhe");
    auto old = ic.list();
    auto *actions = old->toActionable();
    const auto &custom = old->candidate(0);
    assert(custom.text().toString() == "行鹤" && actions && actions->hasAction(custom));
    auto menu = actions->candidateActions(custom);
    assert(menu.size() == 1 && menu[0].text() == "删除自定义词");
    const auto id = menu[0].id();
    actions->triggerAction(custom, id + 1);
    assert(ic.list() == old);
    ic.type("uurufa");
    auto list = ic.list();
    const auto before = ic.preedit();
    actions->triggerAction(custom, id); // An old menu cannot remove a new candidate.
    assert(ic.list() == list && !actions->hasAction(custom));
    auto *active = list->toActionable();
    assert(active && !active->hasAction(list->candidate(0)));
    assert(active->candidateActions(list->candidate(0)).empty());
    auto *rows = list->toBulk();
    for (int i = 0; i < rows->totalSize(); ++i) {
        const auto &prefix = rows->candidateFromAll(i);
        if (prefix.text().toString() != "行鹤") {
            continue;
        }
        assert(active->hasAction(prefix));
        active->triggerAction(prefix, id);
        assert(ic.list() && ic.list() != list && ic.preedit() == before && ic.committed.empty());
        assert(ic.send(FcitxKey_Escape));
        ic.expect("");
        ic.type("xkhe");
        auto current = ic.list();
        assert(!current->toActionable()->hasAction(current->candidate(0)));
        // Leave the same learned word for the package's persistence check.
        ic.click("行");
        ic.click("鹤");
        ic.expect("行鹤");
        return;
    }
    assert(false && "missing custom prefix");
}
#endif

void fallback(Instance &instance) {
    Editor ic(instance);
    // Both 好吗 and 好嘛 are natural. Dropping the context would put 马 first.
    const std::initializer_list<std::string_view> afterHao = {"吗", "嘛"};
    auto first = [&](std::initializer_list<std::string_view> expected,
                     KeySym key = FcitxKey_Escape,
                     std::source_location where = std::source_location::current()) {
        ic.type("ma");
        const auto rows = ic.list();
        assert(rows && rows->size() > 0);
        auto *all = rows->toBulk();
        assert(all && all->totalSize() > 0);
        std::vector<std::string> top;
        for (int i = 0; i < 5 && i < all->totalSize(); ++i) {
            top.push_back(all->candidateFromAll(i).text().toString());
        }
        const auto visible = [&](auto word) {
            return std::find(top.begin(), top.end(), word) != top.end();
        };
        if (std::find(expected.begin(), expected.end(), top.front()) == expected.end() ||
            !std::all_of(expected.begin(), expected.end(), visible)) {
            std::cerr << "XHIM tests.cpp:" << where.line() << " unexpected ma candidates";
            for (const auto &word : top) {
                std::cerr << " " << word;
            }
            std::cerr << std::endl;
            std::abort();
        }
        assert(ic.send(key));
        ic.expect(key == FcitxKey_space ? top.front() : "");
    };
    first({"马"});
    checkVersion(ic);
    assert(ic.send(FcitxKey_Return));
    ic.expect("xhimver");
    assert(!ic.send(FcitxKey_Return));
    ic.type("hc ");
    ic.expect("好");
    ic.type(".");
    ic.expect("。");
    first({"马"});
    assert(!ic.send(FcitxKey_BackSpace));
    first(afterHao);
    checkVersion(ic);
    assert(ic.send(FcitxKey_Escape));
    ic.expect("");
    checkVersion(ic);
    ic.type(" ");
    ic.expect("");
    first(afterHao, FcitxKey_space); // Cancelling a composition keeps the committed context.
    assert(!ic.send(FcitxKey_BackSpace));
    first(afterHao);
    assert(!ic.send(FcitxKey_Left));
    first({"马"});
    assert(!ic.send(FcitxKey_Right));
    first(afterHao);
    assert(!ic.send(FcitxKey_Home));
    first({"马"});
    assert(!ic.send(FcitxKey_End));
    first(afterHao);
    assert(!ic.send(FcitxKey_BackSpace));
    first({"马"});
    ic.type("yjvg ");
    ic.expect("验证");
    first({"码"});
    ic.type(",");
    ic.expect("，");
    assert(!ic.send(FcitxKey_Left));
    assert(!ic.send(FcitxKey_Delete));
    assert(!ic.send(FcitxKey_End));
    first({"码"});
    assert(!ic.send(FcitxKey_Return));
    first({"马"});
    ic.type("ngpwvi ");
    ic.expect("能配置");
    ic.type("shift");
    assert(ic.send(FcitxKey_Return));
    ic.expect("shift");
    ic.type("uhpk");
    ic.click("上屏");
    ic.expect("上屏");
    first({"吗"});
    Editor other(instance);
    other.type("ma ");
    other.expect("马");

    ic.setCapabilityFlags(CapabilityFlag::SurroundingText);
    ic.surroundingText().setText("验证好", 2, 3);
    ic.updateSurroundingText();
    checkVersion(ic);
    assert(ic.send(FcitxKey_Escape));
    ic.expect("");
    first({"码"});
    ic.surroundingText().setText("", 0, 0);
    ic.updateSurroundingText();
    checkVersion(ic);
    assert(ic.send(FcitxKey_Escape));
    ic.expect("");
    first({"马"});
    // A still-valid but outdated empty snapshot cannot override a later commit.
    ic.type("hc ");
    ic.expect("好");
    first(afterHao);
    ic.surroundingText().setText("", 0, 0);
    ic.updateSurroundingText();
    first({"马"});
    // Fcitx may still cache text from a private field when the flag changes back.
    ic.setCapabilityFlags(CapabilityFlags(CapabilityFlag::Sensitive) |
                          CapabilityFlag::SurroundingText);
    ic.surroundingText().setText("验证", 2, 2);
    ic.updateSurroundingText();
    ic.setCapabilityFlags(CapabilityFlag::SurroundingText);
    first({"马"});
    ic.surroundingText().setText("好", 1, 1);
    ic.updateSurroundingText();
    first(afterHao);
    ic.setCapabilityFlags(CapabilityFlags());
    ic.setCapabilityFlags(CapabilityFlag::SurroundingText);
    first({"马"});
    ic.updateSurroundingText();
    first(afterHao);
    ic.focusOut();
    ic.focusIn();
    first({"马"});
    ic.setCapabilityFlags(CapabilityFlags());
    first({"马"});
    ic.type("hc ");
    ic.expect("好");
    ic.setCapabilityFlags(CapabilityFlag::Sensitive);
    assert(!ic.send(FcitxKey_m));
    ic.setCapabilityFlags(CapabilityFlags());
    first({"马"});
    ic.type("hc ");
    ic.expect("好");
    ic.focusOut();
    ic.focusIn();
    first({"马"});
    ic.type("hc ");
    ic.expect("好");
    assert(!ic.send(FcitxKey_v, KeyState::Ctrl));
    first({"马"});
    ic.type("hc ");
    ic.expect("好");
    ic.reset();
    first({"马"});
}

void shiftInput(Instance &instance) {
    Editor ic(instance);
    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    auto tap = [&](KeySym shift) {
        assert(!ic.send(shift));
        assert(!ic.send(shift, KeyState::Shift, true));
    };

    // With no composition, the configured Fcitx switch must work in both directions.
    tap(FcitxKey_Shift_L);
    assert(instance.inputMethod(&ic) != "xhim");
    tap(FcitxKey_Shift_L);
    assert(instance.inputMethod(&ic) == "xhim");

    assert(!ic.send(FcitxKey_Shift_L));
    assert(ic.send(FcitxKey_c, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    ic.type("ode,");
    assert(!ic.send(FcitxKey_Shift_L));
    assert(ic.send(FcitxKey_g, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    ic.type("itHub");
    assert(!ic.send(FcitxKey_Shift_R));
    assert(ic.send(FcitxKey_exclam, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    assert(ic.committed.empty() && !ic.preedit().empty());
    tap(FcitxKey_Shift_L);
    ic.expect("Code,GitHub!");
    assert(instance.inputMethod(&ic) == "xhim");

    ic.type("nihc");
    assert(ic.preedit() == "ni'hc");
    tap(FcitxKey_Shift_R);
    ic.expect("nihc");
    ic.type("nihc ");
    ic.expect("你好");

    ic.type("Gemini");
    tap(FcitxKey_Shift_L);
    ic.expect("Gemini");
    ic.type("gem");
    assert(ic.list()->candidate(1).text().toString() == "Gemini");
    ic.click("Gemini");
    ic.expect("Gemini");
    ic.type("gemini ");
    ic.expect("Gemini");

    // The tap must also work without a global Shift binding.
    RawConfig shortcuts;
    shortcuts["Hotkey/AltTriggerKeys"] = "";
    instance.globalConfig().load(shortcuts, true);
    assert(instance.globalConfig().altTriggerKeys().empty());
    tap(FcitxKey_Shift_L);
    assert(instance.inputMethod(&ic) == "xhim");

    ic.type("ciku");
    ic.click("词");
    tap(FcitxKey_Shift_L);
    ic.expect("ciku");

    ic.type("test.user@x");
    assert(ic.send(FcitxKey_F3));
    ic.type("123.org");
    assert(!ic.send(FcitxKey_Shift_L));
    assert(ic.committed.empty());
    assert(!ic.send(FcitxKey_g, KeyState::Shift, true));
    assert(!ic.send(FcitxKey_Shift_L, KeyStates(), true));
    ic.expect("test.user@x123.org");

    ic.type("nihc");
    assert(!ic.send(FcitxKey_Shift_R));
    assert(ic.send(FcitxKey_Left, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    ic.type("v");
    tap(FcitxKey_Shift_R);
    ic.expect("nihv");

    ic.type("ai");
    assert(!ic.send(FcitxKey_Shift_L));
    assert(!ic.send(FcitxKey_Control_L, KeyState::Shift));
    assert(!ic.send(FcitxKey_Control_L, KeyState::Ctrl_Shift, true));
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Ctrl));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Ctrl_Shift, true));
    assert(!ic.send(FcitxKey_Shift_L));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    assert(ic.committed.empty() && ic.preedit() == "ai");
    assert(!ic.send(FcitxKey_Shift_L));
    ic.reset();
    ic.type("ni");
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    assert(ic.committed.empty() && ic.preedit() == "ni");

    assert(!ic.send(FcitxKey_Shift_R));
    ic.setCapabilityFlags(CapabilityFlag::Sensitive);
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    ic.expect("");
}

// Fcitx 5.1.22 moved transient mode hints out of the composition's auxiliary text.
std::string modeHint(const auto &panel) {
    if constexpr (requires { panel.overlayMessage(); }) {
        return panel.overlayMessage().toString();
    } else {
        return panel.auxUp().toString();
    }
}

void shiftWhenFirst(Instance &instance, bool withKeyboard) {
    auto &manager = instance.inputMethodManager();
    const auto original = manager.currentGroup();
    const auto &keyboard = original.inputMethodList().front();
    assert(keyboard.name().starts_with("keyboard-"));
    auto group = original;
    group.inputMethodList().clear();
    group.inputMethodList().emplace_back("xhim");
    if (withKeyboard) {
        group.inputMethodList().push_back(keyboard);
    }
    group.setDefaultInputMethod(withKeyboard ? keyboard.name() : "xhim");
    manager.setGroup(group);
    const auto &methods = manager.currentGroup().inputMethodList();
    assert(methods.size() == (withKeyboard ? 2 : 1) && methods.front().name() == "xhim");
    RawConfig global;
    global["Hotkey/AltTriggerKeys/0"] = "Shift_L";
    global["Behavior/CompactInputMethodInformation"] = "True";
    global["Behavior/ShowInputMethodInformation"] = "True";
    instance.globalConfig().load(global, true);
    assert(!instance.globalConfig().altTriggerKeys().empty());

    Editor ic(instance);
    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    if (withKeyboard) {
        // The global shortcut must still return to XHIM from another active method.
        instance.setCurrentInputMethod(&ic, keyboard.name(), true);
        assert(instance.inputMethod(&ic) == keyboard.name());
        assert(!ic.send(FcitxKey_Shift_L));
        assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
        assert(instance.inputMethod(&ic) == "xhim");
    }
    auto tap = [&](KeySym shift) {
        assert(!ic.send(shift));
        assert(!ic.send(shift, KeyState::Shift, true));
        assert(instance.inputMethod(&ic) == "xhim");
    };
    auto hint = [&] { return modeHint(ic.inputPanel()); };
    assert(instance.inputMethodLabel(&ic) == "中");
    assert(instance.inputMethodIcon(&ic) == "fcitx-xhim");
    tap(FcitxKey_Shift_L);
    assert(instance.inputMethodLabel(&ic) == "英" && hint() == "英");
    assert(instance.inputMethodIcon(&ic) == "input-keyboard");
    for (char c : std::string("nihc 1,./")) {
        assert(!ic.send(static_cast<KeySym>(c)));
    }
    assert(hint().empty());
    assert(!ic.send(FcitxKey_Shift_R));
    assert(!ic.send(FcitxKey_a, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    assert(instance.inputMethodLabel(&ic) == "英");
    ic.expect("");

    // Each editor owns its mode. A press in one editor cannot switch another.
    assert(!ic.send(FcitxKey_Shift_L));
    ic.focusOut();
    {
        Editor other(instance);
        assert(!other.send(FcitxKey_Shift_L, KeyState::Shift, true));
        assert(instance.inputMethodLabel(&other) == "中");
        other.type("nihc ");
        other.expect("你好");
    }
    ic.focusIn();
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    assert(instance.inputMethodLabel(&ic) == "英");
    tap(FcitxKey_Shift_R);
    assert(instance.inputMethodLabel(&ic) == "中" && hint() == "中");
    ic.type("nihc ");
    ic.expect("你好");

    // Enter commits literal text once. Shift commits it and stays in English.
    ic.type("nihc");
    assert(ic.send(FcitxKey_Return));
    ic.expect("nihc");
    assert(instance.inputMethodLabel(&ic) == "中");
    assert(!ic.send(FcitxKey_Shift_L));
    assert(ic.send(FcitxKey_c, KeyState::Shift));
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Shift, true));
    ic.type("ode,GitHub!");
    tap(FcitxKey_Shift_R);
    ic.expect("Code,GitHub!");
    assert(hint() == "英" && !ic.send(FcitxKey_n));

    // Disabling the switch resets both focused and inactive English editors.
    auto &engine = *instance.inputMethodEngine("xhim");
    const auto &entry = *manager.entry("xhim");
    auto setShiftSwitch = [&](bool enabled) {
        RawConfig config;
        config["ShiftSwitch"] = enabled ? "True" : "False";
        engine.setConfigForInputMethod(entry, config);
        // Some Fcitx versions comment out default values in the INI file.
        auto check = [&] {
            RawConfig actual;
            engine.getConfigForInputMethod(entry)->save(actual);
            assert(actual["ShiftSwitch"].value() == config["ShiftSwitch"].value());
        };
        check();
        engine.reloadConfig();
        check();
    };
    ic.focusOut();
    {
        Editor other(instance);
        assert(!other.send(FcitxKey_Shift_R));
        assert(!other.send(FcitxKey_Shift_R, KeyState::Shift, true));
        assert(instance.inputMethodLabel(&other) == "英");
        setShiftSwitch(false);
        assert(instance.inputMethodLabel(&other) == "中");
        other.type("nihc ");
        other.expect("你好");
    }
    ic.focusIn();
    assert(instance.inputMethodLabel(&ic) == "中");
    tap(FcitxKey_Shift_L);
    tap(FcitxKey_Shift_R);
    assert(instance.inputMethodLabel(&ic) == "中" && hint().empty());
    // A file reload also applies immediately, without discarding the composition.
    setShiftSwitch(true);
    ic.type("Code,GitHub!");
    RawConfig saved;
    readAsIni(saved, "conf/xhim.conf");
    saved["ShiftSwitch"] = "False";
    assert(safeSaveAsIni(saved, "conf/xhim.conf"));
    engine.reloadConfig();
    tap(FcitxKey_Shift_L);
    ic.expect("Code,GitHub!");
    assert(instance.inputMethodLabel(&ic) == "中" && hint().empty());
    ic.type("nihc ");
    ic.expect("你好");
    // A key held during the setting change must not toggle on release.
    assert(!ic.send(FcitxKey_Shift_R));
    setShiftSwitch(true);
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    assert(instance.inputMethodLabel(&ic) == "中");
    tap(FcitxKey_Shift_R);
    assert(instance.inputMethodLabel(&ic) == "英");

    global["Behavior/CompactInputMethodInformation"] = "False";
    instance.globalConfig().load(global, true);
    tap(FcitxKey_Shift_L);
    assert(hint().find("中文混输") != std::string::npos);
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Ctrl));
    assert(!ic.send(FcitxKey_Shift_L, KeyState::Ctrl_Shift, true));
    assert(instance.inputMethodLabel(&ic) == "中");
    ic.type("ni");
    assert(!ic.send(FcitxKey_Shift_R));
    ic.setCapabilityFlags(CapabilityFlag::Sensitive);
    assert(!ic.send(FcitxKey_Shift_R, KeyState::Shift, true));
    tap(FcitxKey_Shift_L);
    assert(!ic.send(FcitxKey_n));
    assert(instance.inputMethodLabel(&ic) == "中" && hint().empty());
    ic.expect("");

    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    global["Hotkey/AltTriggerKeys"].removeAll();
    global["Behavior/ShowInputMethodInformation"] = "False";
    instance.globalConfig().load(global, true);
    assert(instance.globalConfig().altTriggerKeys().empty());
    tap(FcitxKey_Shift_L);
    assert(instance.inputMethodLabel(&ic) == "英" && hint().empty());

    // Fcitx routes password fields to the layout keyboard by default.
    {
        Editor password(instance);
        password.setCapabilityFlags(CapabilityFlag::Password);
        assert(instance.inputMethod(&password) == keyboard.name());
        assert(!password.send(FcitxKey_Shift_L));
        assert(!password.send(FcitxKey_Shift_L, KeyState::Shift, true));
        assert(!password.send(FcitxKey_n));
        password.expect("");
    }

    // Moving the keyboard to the first slot hands control back to Fcitx.
    manager.setGroup(original);
    instance.setCurrentInputMethod(&ic, "xhim", true);
    assert(instance.inputMethodLabel(&ic) == "鹤");
    assert(instance.inputMethodIcon(&ic) == "fcitx-xhim");
    ic.type("nihc ");
    ic.expect("你好");
}

void settings(Instance &instance) {
    auto &engine = *instance.inputMethodEngine("xhim");
    const auto &entry = *instance.inputMethodManager().entry("xhim");
    assert(entry.isConfigurable() && engine.getConfigForInputMethod(entry));
    Editor ic(instance);
    auto hasCorrection = [&] {
        auto *all = ic.list()->toBulk();
        for (int i = 0; i < all->totalSize(); ++i) {
            if (all->candidateFromAll(i).text().toString() == "你好") {
                return true;
            }
        }
        return false;
    };
    RawConfig global;
    global["Behavior/DefaultPageSize"] = "3";
    instance.globalConfig().load(global, true);
    ic.type("ui");
    assert(ic.list()->size() == 3);
    ic.type("4");
    assert(ic.send(FcitxKey_Return));
    ic.expect("ui4");
    ic.type("nih");
    RawConfig config;
    config["PageSize"] = "10";
    config["Correct"] = "False";
    engine.setConfigForInputMethod(entry, config);
    ic.type("v");
    assert(ic.list()->size() == 3 && hasCorrection());
    assert(ic.send(FcitxKey_Escape));
    ic.type("nihv");
    assert(!hasCorrection());
    assert(ic.send(FcitxKey_Escape));

    ic.type("ui");
    assert(ic.list()->size() == 10 && ic.list()->label(9).toString().starts_with("0"));
    const auto tenth = ic.list()->candidate(9).text().toString();
    ic.type("0");
    ic.expect(tenth);
    ic.type("ui");
    assert(ic.send(FcitxKey_Page_Down));
    assert(ic.list()->toPageable()->currentPage() == 1);
    const auto eleventh = ic.list()->toBulk()->candidateFromAll(10).text().toString();
    ic.type("1");
    ic.expect(eleventh);
    ic.type("ui");
    assert(ic.send(FcitxKey_KP_1) && ic.send(FcitxKey_F3));
    ic.type("0");
    assert(ic.send(FcitxKey_Return));
    ic.expect("ui10");

    RawConfig saved;
    readAsIni(saved, "conf/xhim.conf");
    assert(saved["Correct"].value() == "False" && saved["PageSize"].value() == "10");
    saved["PageSize"] = "1";
    assert(safeSaveAsIni(saved, "conf/xhim.conf"));
    engine.reloadConfig();
    ic.type("ui");
    assert(ic.list()->size() == 1);
    assert(ic.send(FcitxKey_Escape));
    checkVersion(ic);
    assert(ic.send(FcitxKey_Escape));

    RawConfig follow;
    follow["PageSize"] = "0";
    engine.setConfigForInputMethod(entry, follow);
    ic.type("nihv");
    assert(ic.list()->size() == 3 && !hasCorrection());
    assert(ic.send(FcitxKey_Escape));
    global["Behavior/DefaultPageSize"] = "7";
    instance.globalConfig().load(global, true);
    ic.type("ui");
    assert(ic.list()->size() == 7);
    assert(ic.send(FcitxKey_Escape));
}

void test(Instance &instance) {
    assert(instance.inputMethodManager().entry("xhim"));
    assert(instance.inputMethodEngine("xhim"));
    auto group = instance.inputMethodManager().currentGroup();
    group.inputMethodList().emplace_back("xhim");
    group.setDefaultInputMethod("xhim");
    instance.inputMethodManager().setGroup(group);

    Editor ic(instance);
    ic.type("nihc");
    assert(ic.inputPanel().preedit().toString() == "ni'hc");
    ic.type(" ");
    ic.expect("你好");
    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    ic.type("uurufa");
    assert(ic.preedit() == "uu'ru'fa" && ic.inputPanel().preedit().empty());
    assert(ic.send(FcitxKey_Left));
    assert(ic.inputPanel().clientPreedit().cursor() == 7);
    assert(ic.send(FcitxKey_End));
    ic.type("1");
    ic.expect("输入法");
    ic.type("aidamoxk ");
    ic.expect("AI大模型");
    ic.type("ciku");
    assert(ic.list()->candidate(0).text().toString() == "词库");
    assert(ic.send(FcitxKey_Down) && ic.list()->cursorIndex() == 1);
    assert(ic.send(FcitxKey_Up) && ic.list()->cursorIndex() == 0);
    assert(ic.send(FcitxKey_Page_Down));
    assert(ic.list()->toPageable()->currentPage() == 1);
    assert(ic.send(FcitxKey_Page_Up));
    assert(ic.list()->toPageable()->currentPage() == 0);
    assert(ic.send(FcitxKey_Escape));
    ic.expect("");

    ic.type("ai");
    ic.list()->toPageable()->next();
    assert(ic.list()->toPageable()->currentPage() == 1);
    const auto nextPage = ic.list()->candidate(0).text().toString();
    ic.type("1");
    ic.expect(nextPage);

    ic.type("buzdxm");
    assert(ic.list()->candidate(0).text().toString() == "不在线");
    ic.click("不在线");
    ic.expect("不在线");
    // The frequency fixture checks a new message with no preceding words.
    assert(!ic.send(FcitxKey_Return));
    ic.type("jijm");
    assert(ic.list()->candidate(3).text().toString() == "纪检");
    ic.click("纪检");
    ic.expect("纪检");
    ic.type("nihc");
    assert(ic.send(FcitxKey_Left, KeyState::Shift));
    ic.type("v");
    assert(ic.send(FcitxKey_Return));
    ic.expect("nihv");
    ic.type("xkhe");
    ic.click("行");
    assert(ic.preedit() == "行he" && ic.inputPanel().clientPreedit().cursor() == 5);
    assert(ic.send(FcitxKey_BackSpace));
    assert(ic.preedit() == "xk'he");
    ic.click("行");
    ic.click("鹤");
    ic.expect("行鹤");

    ic.type("wohxle");
    assert(ic.send(FcitxKey_F3));
    ic.type("100yr ");
    ic.expect("我花了100元");
    assert(ic.send(FcitxKey_h, KeyState::Shift));
    ic.type("ello");
    assert(ic.send(FcitxKey_Return));
    ic.expect("Hello");
    ic.type("hello ");
    ic.expect("Hello");
    ic.type(",!");
    ic.expect("，！");
    ic.setCapabilityFlags(CapabilityFlag::SurroundingText);
    ic.surroundingText().setText("金额3", 3, 3);
    ic.updateSurroundingText();
    ic.type(".");
    ic.expect(".");
    ic.surroundingText().setText("生成式", 3, 3);
    ic.updateSurroundingText();
    ic.type("ai ");
    ic.expect("AI");
    // Accepting a contextual default must not permanently pin "AI".
    ic.surroundingText().setText("", 0, 0);
    ic.updateSurroundingText();
    ic.type("ai");
    assert(ic.list()->candidate(0).text().toString() != "AI");
    assert(ic.send(FcitxKey_Escape));
    ic.surroundingText().setText("生成式", 3, 3);
    ic.updateSurroundingText();
    ic.type("ai");
    assert(ic.list()->candidate(0).text().toString() == "AI");
    ic.click("AI");
    ic.expect("AI");
    ic.surroundingText().setText("", 0, 0);
    ic.updateSurroundingText();
    ic.type("ai ");
    ic.expect("AI");
    assert(!ic.send(FcitxKey_c, KeyState::Ctrl));
    assert(!ic.send(FcitxKey_n, KeyStates(), true));
    assert(!ic.send(FcitxKey_7));
    ic.type("nihc");
    auto old = ic.list();
    ic.focusOut();
    ic.expect("");
    ic.focusIn();
    ic.type("ni");
    old->candidate(0).select(&ic);
    assert(ic.committed.empty());
    ic.reset();
    ic.expect("");
    ic.type("ciku");
    ic.click("词");
    auto pending = ic.list();
    ic.setCapabilityFlags(CapabilityFlag::Sensitive);
    pending->candidate(0).select(&ic);
    ic.expect("");
    for (auto flag :
         {CapabilityFlag::Password, CapabilityFlag::Sensitive, CapabilityFlag::Disable}) {
        ic.setCapabilityFlags(flag);
        assert(!ic.send(FcitxKey_n));
        ic.expect("");
    }
    Editor other(instance);
    other.type("xkhe ");
    other.expect("行鹤");
    other.type("xkheuurufa ");
    other.expect("行鹤输入法");
#if __has_include(<fcitx/candidateaction.h>)
    checkRemoval(other);
#endif
    sameCodeWords(instance);
    fallback(instance);
    settings(instance);
    shiftInput(instance);
    shiftWhenFirst(instance, false);
    shiftWhenFirst(instance, true);
}

class Checks final : public AddonInstance {
public:
    explicit Checks(Instance &instance)
        : run_(instance.eventLoop().addDeferEvent([&instance](EventSource *) {
              test(instance);
              std::cout << "XHIM_FCITX_OK" << std::endl;
              instance.exit();
              return false;
          })) {}

private:
    std::unique_ptr<EventSource> run_;
};

class Factory final : public AddonFactory {
public:
    AddonInstance *create(AddonManager *manager) override {
        return new Checks(*manager->instance());
    }
};
} // namespace

FCITX_ADDON_FACTORY(Factory)
