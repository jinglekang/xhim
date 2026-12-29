// Compile the production C++ bridge with deterministic FFI output. This tests
// Fcitx Text/callback contracts, not a decoder or a real GTK/Qt/Wayland client.
#include "../addon.cpp"
#include <functional>
#include <iostream>
#include <utility>
#include <vector>

#define CHECK(value) do { if (!(value)) { \
    std::cerr << "contract.cpp:" << __LINE__ << ": " #value << std::endl; \
    std::abort(); \
} } while (false)

namespace {
struct Model {};
struct History {};
int liveHistory = 0;
int commits = 0;
bool hadContext = false;
struct State { std::string text, context; };
int liveStates = 0;
int keyCalls = 0;
std::string receivedContext;
constexpr auto sample = "行𠮷🙂éhe";

extern "C" {
Model *xhim_load(const char *, const char *) { return new Model; }
void xhim_unload(Model *p) { delete p; }
State *xhim_create(size_t, bool) { ++liveStates; return new State; }
void xhim_destroy(State *p) { --liveStates; delete p; }
History *xhim_history_create() { ++liveHistory; return new History; }
void xhim_history_destroy(History *p) { --liveHistory; delete p; }
void xhim_history_edit(History *, const char *) {}
void xhim_committed(const Model *, State *, History *) { ++commits; }
bool xhim_custom_word(const State *, size_t) { return false; }
bool xhim_remove_custom_word(const Model *, State *, size_t, View *) { return false; }
bool xhim_key(const Model *, State *state, History *, const char *symbol, bool,
              const char *context, int, View *view) {
    hadContext = context;
    receivedContext = context ? context : "";
    ++keyCalls;
    *view = {};
    const std::string key(symbol);
    if (key == "commit") {
        state->text = "完成";
        view->commit = {state->text.data(), state->text.size()};
    } else if (key != "cancel") {
        state->text = sample;
        view->preedit = {state->text.data(), state->text.size()};
        view->start = 3;
        view->end = 11;
        view->cursor = key == "left" ? 3 : 11;
    }
    return true;
}
} // extern "C"

class Client final : public InputContext {
public:
    explicit Client(Instance &instance) : InputContext(instance.inputContextManager()) {
        created();
        focusIn();
    }
    ~Client() override { if (!closed) { destroy(); } }
    const char *frontend() const override { return "xhim-contract"; }
    std::vector<Text> updates;
    bool closed = false;
    std::vector<std::string> commits;
    std::function<void()> onPreedit, onCommit;
    void commitStringImpl(const std::string &text) override {
        commits.push_back(text);
        if (auto callback = std::exchange(onCommit, {})) { callback(); }
    }
    void updatePreeditImpl() override {
        updates.push_back(inputPanel().clientPreedit());
        const auto &text = updates.back();
        const auto value = text.toString();
        CHECK(utf8::validate(value));
        CHECK(text.cursor() == -1 ||
              (text.cursor() >= 0 && static_cast<size_t>(text.cursor()) <= value.size() &&
               utf8::validate(value.substr(0, text.cursor()))));
        for (size_t i = 0; i < text.size(); ++i) {
            CHECK(utf8::validate(text.stringAt(i)));
        }
        if (auto callback = std::exchange(onPreedit, {})) { callback(); }
    }
    void deleteSurroundingTextImpl(int, unsigned int) override {
        CHECK(false && "bridge must not delete surrounding text");
    }
    void forwardKeyImpl(const ForwardKeyEvent &) override {
        CHECK(false && "bridge returns unhandled keys instead of forwarding them");
    }
    void close() { destroy(); closed = true; }
};

const InputMethodEntry entry("xhim", "XHIM", "zh_CN", "xhim");
void reset(Xhim &engine, Client &ic) {
    InputContextEvent event(&ic, EventType::InputContextReset);
    engine.reset(entry, event);
}
void unicodeRendering(Xhim &engine, Instance &instance) {
    Client ic(instance);
    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    for (const auto *direction : {"left", "right"}) {
        CHECK(engine.process(ic, direction, false, -1));
        const auto &text = ic.updates.back();
        CHECK(text.toString() == sample);
        CHECK(text.cursor() == (std::string(direction) == "left" ? 3 : 11));
        CHECK(text.size() == 3);
        CHECK(text.stringAt(1) == "𠮷🙂");
        CHECK(text.formatAt(1).test(TextFormatFlag::HighLight));
        CHECK(text.toStringForCommit().empty());
        CHECK(ic.inputPanel().preedit().empty());
    }
    reset(engine, ic);
    CHECK(ic.updates.back().empty());
    CHECK(liveStates == 0);
}
void capabilityRouting(Xhim &engine, Instance &instance) {
    Client ic(instance);
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(ic.updates.empty());
    CHECK(ic.inputPanel().preedit().toString() == sample);
    const auto calls = keyCalls;
    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    CHECK(!ic.updates.empty() && ic.updates.back().toString() == sample);
    CHECK(ic.inputPanel().preedit().empty());
    ic.setEnablePreedit(false);
    CHECK(ic.updates.back().empty());
    CHECK(ic.inputPanel().clientPreedit().empty());
    CHECK(ic.inputPanel().preedit().toString() == sample);
    ic.setEnablePreedit(true);
    CHECK(ic.updates.back().toString() == sample);
    CHECK(ic.updates.back().cursor() == 11);
    ic.setCapabilityFlags(CapabilityFlags());
    CHECK(ic.updates.back().empty());
    CHECK(ic.inputPanel().clientPreedit().empty());
    CHECK(keyCalls == calls); // rerouting must not send an extra editing key
    reset(engine, ic);
    // The global capability watcher must leave other engines' panels alone.
    Client unrelated(instance);
    unrelated.inputPanel().setPreedit(Text("other engine"));
    unrelated.setCapabilityFlags(CapabilityFlag::Preedit);
    CHECK(unrelated.inputPanel().preedit().toString() == "other engine");
    CHECK(unrelated.updates.empty());
}
void unicodeSurrounding(Xhim &engine, Instance &instance) {
    Client ic(instance);
    ic.setCapabilityFlags(CapabilityFlag::SurroundingText);
    std::string prefix;
    for (int i = 0; i < 140; ++i) { prefix += "𠮷"; }
    prefix += "🙂é3";
    // Fcitx indices count Unicode scalars, unlike Wayland wire byte offsets.
    const auto pos = utf8::length(prefix);
    ic.surroundingText().setText(prefix + "选中后文", pos + 2, pos);
    ic.updateSurroundingText();
    CHECK(engine.process(ic, "right", false, -1));
    const auto expected = prefix.substr(utf8::ncharByteLength(prefix.begin(), pos - 128));
    CHECK(hadContext && receivedContext == expected && utf8::length(receivedContext) == 128);
    reset(engine, ic);
    ic.surroundingText().setText(prefix + "选中后文", pos, pos + 2);
    ic.updateSurroundingText();
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(receivedContext == expected);
    reset(engine, ic);
    ic.surroundingText().setText("", 0, 0);
    ic.updateSurroundingText();
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(hadContext && receivedContext.empty());
    reset(engine, ic);
    ic.surroundingText().setText("验证", 0, 0);
    ic.updateSurroundingText();
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(hadContext && receivedContext.empty());
    reset(engine, ic);
    ic.surroundingText().invalidate();
    ic.updateSurroundingText();
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(!hadContext && receivedContext.empty());
    reset(engine, ic);
    ic.surroundingText().setText("𠮷", 4, 4); // invalid scalar index
    ic.updateSurroundingText();
    CHECK(!ic.surroundingText().isValid());
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(!hadContext && receivedContext.empty());
    reset(engine, ic);
}
void callbackReentry(Xhim &engine, Instance &instance) {
    Client ic(instance);
    ic.setCapabilityFlags(CapabilityFlag::Preedit);
    ic.onPreedit = [&] { reset(engine, ic); };
    CHECK(engine.process(ic, "right", false, -1));
    CHECK(ic.updates.size() == 2 && ic.updates.back().empty());
    CHECK(liveStates == 0);
    CHECK(engine.process(ic, "right", false, -1));
    const auto before = commits;
    ic.onCommit = [&] { reset(engine, ic); };
    CHECK(engine.process(ic, "commit", false, -1));
    CHECK(ic.commits == std::vector<std::string>{"完成"});
    CHECK(ic.updates.back().empty() && liveStates == 0);
    CHECK(commits == before);
    ic.onCommit = [&] { ic.setCapabilityFlags(CapabilityFlag::Sensitive); };
    CHECK(engine.process(ic, "commit", false, -1));
    CHECK(commits == before && liveHistory == 0);
    // The client may unregister itself before its C++ object is destroyed.
    Client closing(instance);
    closing.onCommit = [&] { closing.close(); };
    CHECK(engine.process(closing, "commit", false, -1));
    CHECK(closing.commits == std::vector<std::string>{"完成"});
    CHECK(liveStates == 0 && commits == before);
}
} // namespace

int main(int argc, char **argv) {
    Instance instance(argc, argv);
    instance.addonManager().registerDefaultLoader(nullptr);
    instance.initialize();
    Xhim engine(ModelPtr(new Model, xhim_unload));
    CHECK(engine.attach(instance));
    unicodeRendering(engine, instance);
    std::cout << "unicodeRendering OK" << std::endl;
    unicodeSurrounding(engine, instance);
    std::cout << "unicodeSurrounding OK" << std::endl;
    callbackReentry(engine, instance);
    std::cout << "callbackReentry OK" << std::endl;
    capabilityRouting(engine, instance);
    std::cout << "capabilityRouting OK" << std::endl;
    CHECK(liveStates == 0 && liveHistory == 0);
    std::cout << "XHIM_FCITX_CONTRACT_OK" << std::endl;
}
