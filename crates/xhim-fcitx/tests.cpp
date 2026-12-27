// Loaded only in an isolated fcitx5 process during Linux packaging.
#include <fcitx-utils/event.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputmethodmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/surroundingtext.h>

#include <cassert>
#include <cstdlib>
#include <iostream>
#include <source_location>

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
