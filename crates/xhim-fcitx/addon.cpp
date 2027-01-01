#include <fcitx-config/configuration.h>
#include <fcitx-config/iniparser.h>
#include <fcitx-utils/log.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addonmanager.h>
#if __has_include(<fcitx/candidateaction.h>)
#include <fcitx/candidateaction.h>
#endif
#include <fcitx/candidatelist.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextmanager.h>
#include <fcitx/inputcontextproperty.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/inputmethodmanager.h>
#include <fcitx/inputpanel.h>
#include <fcitx/instance.h>
#include <fcitx/surroundingtext.h>

#include <algorithm>
#include <filesystem>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

// Fcitx changed its XDG path API from strings to filesystem paths.
#if __has_include(<fcitx-utils/standardpaths.h>)
#include <fcitx-utils/standardpaths.h>
using Paths = fcitx::StandardPaths;
constexpr auto PackageData = fcitx::StandardPathsType::PkgData;
#else
#include <fcitx-utils/standardpath.h>
using Paths = fcitx::StandardPath;
constexpr auto PackageData = fcitx::StandardPath::Type::PkgData;
#endif

namespace {
using namespace fcitx;

constexpr char ConfigFile[] = "conf/xhim.conf";
FCITX_CONFIGURATION_CLASS(
    XhimConfig,
    Option<int, IntConstrain> pageSize{this, "PageSize", "每页候选数（0 跟随全局）",
                                       0, IntConstrain(0, 10)};
    Option<bool> correct{this, "Correct", "邻键纠错", true};
    Option<bool> shiftSwitch{this, "ShiftSwitch", "单按 Shift 切换中英文", true};);

// Borrowed until the next call on the same state. All text is UTF-8.
struct Bytes {
    const char *data;
    size_t len;
    std::string copy() const { return std::string(data, len); }
};

struct View {
    Bytes preedit, commit;
    const Bytes *choices;
    // start/end/cursor are UTF-8 byte offsets in preedit, not raw key indices.
    size_t count, pageSize, highlighted, start, end, cursor;
    bool digits;
};

struct Model;
struct State;
struct History;
extern "C" {
Model *xhim_load(const char *model, const char *user);
void xhim_unload(Model *);
State *xhim_create(size_t pageSize, bool correct);
void xhim_destroy(State *);
History *xhim_history_create();
void xhim_history_destroy(History *);
void xhim_history_edit(History *, const char *symbol);
bool xhim_key(const Model *, State *, History *, const char *symbol, bool shift, const char *context,
              int selected, View *);
void xhim_committed(const Model *, State *, History *);
bool xhim_custom_word(const State *, size_t index);
bool xhim_remove_custom_word(const Model *, State *, size_t index, View *);
}

using ModelPtr = std::unique_ptr<Model, decltype(&xhim_unload)>;
using StatePtr = std::unique_ptr<State, decltype(&xhim_destroy)>;

struct Session final : InputContextProperty {
    StatePtr state{nullptr, xhim_destroy};
    std::unique_ptr<History, decltype(&xhim_history_destroy)> history{nullptr, xhim_history_destroy};
    size_t revision = 0;
    bool stale = false;
    bool english = false;
    KeySym pendingShift = FcitxKey_None;

    void edit(const char *symbol = nullptr) {
        stale = true;
        if (history) {
            ++revision;
            xhim_history_edit(history.get(), symbol);
        }
    }
};

bool restricted(InputContext &ic) {
    auto flags = ic.capabilityFlags();
    return flags.testAny(CapabilityFlag::PasswordOrSensitive) ||
           flags.test(CapabilityFlag::Disable);
}

std::optional<std::string> preceding(InputContext &ic) {
    const auto &surrounding = ic.surroundingText();
    if (!ic.capabilityFlags().test(CapabilityFlag::SurroundingText) || !surrounding.isValid()) {
        return std::nullopt;
    }
    // Fcitx normalizes surrounding indices to Unicode characters, even when
    // the frontend protocol uses bytes (Wayland) or UTF-16 units (Qt).
    const auto end = std::min(surrounding.cursor(), surrounding.anchor());
    if (!end) {
        return std::string();
    }
    const auto start = end > 128 ? end - 128 : 0; // Match the decoder window.
    const auto &text = surrounding.text();
    const auto offset = utf8::ncharByteLength(text.begin(), start);
    return text.substr(offset, utf8::ncharByteLength(text.begin() + offset, end - start));
}

void update(InputContext &ic) {
    const auto context = ic.watch();
    ic.updatePreedit();
    if (context.isValid()) {
        ic.updateUserInterface(UserInterfaceComponent::InputPanel);
    }
}

class Xhim;

class Word final : public CandidateWord {
public:
    Word(Xhim &engine, CandidateList &list, int index, std::string text)
        : CandidateWord(Text(std::move(text))), engine_(engine), list_(list), index_(index) {}
    void select(InputContext *ic) const override;

private:
    friend class WordActions;
    Xhim &engine_;
    CandidateList &list_;
    int index_;
};

// The action API arrived in 5.1.10. Rendering a menu is up to the panel.
#if __has_include(<fcitx/candidateaction.h>)
class WordActions final : public ActionableCandidateList {
public:
    explicit WordActions(InputContext &ic) : context_(ic.watch()) {}

    bool hasAction(const CandidateWord &candidate) const override;

    std::vector<CandidateAction> candidateActions(const CandidateWord &candidate) const override {
        if (!hasAction(candidate)) {
            return {};
        }
        CandidateAction action;
        action.setId(Remove);
        action.setText("删除自定义词");
        return {action};
    }

    void triggerAction(const CandidateWord &candidate, int id) override;

private:
    static constexpr int Remove = 1;
    TrackableObjectReference<InputContext> context_;
};
#endif

class Xhim final : public InputMethodEngineV2 {
public:
    explicit Xhim(ModelPtr model) : model_(std::move(model)) { reloadConfig(); }

    const Configuration *getConfig() const override { return &config_; }

    void reloadConfig() override {
        XhimConfig next;
        readAsIni(next, ConfigFile);
        applyConfig(next);
    }

    void setConfig(const RawConfig &raw) override {
        auto next = config_;
        next.load(raw, true);
        if (safeSaveAsIni(next, ConfigFile)) {
            applyConfig(next);
        } else {
            FCITX_WARN() << "XHIM: failed to save input settings";
        }
    }

    bool attach(Instance &instance) {
        manager_ = &instance.inputContextManager();
        if (!manager_->registerProperty("xhim", &sessions_)) {
            return false;
        }
        // A global Shift shortcut runs before the engine's normal keyEvent.
        shift_ = instance.watchEvent(
            EventType::InputContextKeyEvent, EventWatcherPhase::PreInputMethod,
            [this](Event &event) { handleShift(static_cast<KeyEvent &>(event)); });
        // Fcitx caches a valid snapshot until the client replaces it. Edits
        // and private fields invalidate only our use of it, not other addons'.
        surrounding_ = instance.watchEvent(
            EventType::InputContextSurroundingTextUpdated, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &ic = *static_cast<SurroundingTextUpdatedEvent &>(event).inputContext();
                ic.propertyFor(&sessions_)->stale = restricted(ic);
            });
        preedit_ = instance.watchEvent(
            EventType::InputContextCapabilityAboutToChange, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &change = static_cast<CapabilityAboutToChangeEvent &>(event);
                auto &ic = *change.inputContext();
                auto &session = *ic.propertyFor(&sessions_);
                if (change.oldFlags().test(CapabilityFlag::SurroundingText) &&
                    !change.newFlags().test(CapabilityFlag::SurroundingText)) {
                    session.stale = true;
                }
                auto &panel = ic.inputPanel();
                if (session.state && change.oldFlags().test(CapabilityFlag::Preedit) &&
                    !change.newFlags().test(CapabilityFlag::Preedit) &&
                    !panel.clientPreedit().empty()) {
                    // Clear the client while its old capability still permits it.
                    panel.setPreedit(panel.clientPreedit());
                    panel.setClientPreedit(Text());
                    update(ic);
                }
            });
        privacy_ = instance.watchEvent(
            EventType::InputContextCapabilityChanged, EventWatcherPhase::Default,
            [this](Event &event) {
                auto &ic = *static_cast<CapabilityChangedEvent &>(event).inputContext();
                if (restricted(ic)) {
                    clear(ic);
                } else if (ic.propertyFor(&sessions_)->state &&
                           ic.capabilityFlags().test(CapabilityFlag::Preedit) &&
                           !ic.inputPanel().preedit().empty()) {
                    auto &panel = ic.inputPanel();
                    panel.setClientPreedit(panel.preedit());
                    panel.setPreedit(Text());
                    update(ic);
                }
            });
        return true;
    }

    void reset(const InputMethodEntry &, InputContextEvent &event) override {
        clear(*event.inputContext());
    }

    std::string subMode(const InputMethodEntry &, InputContext &ic) override {
        if (!xhimFirst()) {
            return {};
        }
        return ic.propertyFor(&sessions_)->english ? "英文直通" : "中文混输";
    }

    std::string subModeLabelImpl(const InputMethodEntry &, InputContext &ic) override {
        if (!xhimFirst()) {
            return {};
        }
        return ic.propertyFor(&sessions_)->english ? "英" : "中";
    }

    std::string subModeIconImpl(const InputMethodEntry &, InputContext &ic) override {
        return xhimFirst() && ic.propertyFor(&sessions_)->english ? "input-keyboard" : "";
    }

    void keyEvent(const InputMethodEntry &, KeyEvent &event) override {
        auto &ic = *event.inputContext();
        if (restricted(ic)) {
            clear(ic);
            return;
        }
        const auto key = event.rawKey();
        if (event.isRelease() || key.isModifier()) {
            return;
        }
        auto &session = *ic.propertyFor(&sessions_);
        auto &state = session.state;
        if ((session.english && xhimFirst()) ||
            key.states().unset(KeyState::Shift).testAny(KeyState::SimpleMask) ||
            (!state && key.states().test(KeyState::CapsLock))) {
            session.edit();
            return;
        }
        const auto sym = key.sym();
        const auto ch = Key::keySymToUnicode(sym);
        if (!state && (ch == ' ' || (ch >= '0' && ch <= '9'))) {
            session.edit();
            return;
        }
        const bool shift = key.states().test(KeyState::Shift);
        std::string symbol;
        if (sym >= FcitxKey_KP_0 && sym <= FcitxKey_KP_9) {
            symbol = Key::keySymToString(sym);
        } else if (ch >= 32 && ch <= 126) {
            char c = static_cast<char>(ch);
            if (shift && c >= 'a' && c <= 'z') {
                c -= 'a' - 'A';
            }
            symbol += c;
        } else if (state) {
            symbol = Key::keySymToString(sym);
        } else {
            // Observe editor navigation without consuming it. A shifted move
            // may select text, so require a fresh document snapshot.
            session.edit(shift ? nullptr : Key::keySymToString(sym).c_str());
            return;
        }
        int selected = -1;
        if (state) {
            const auto list = ic.inputPanel().candidateList();
            if (auto *rows = dynamic_cast<CommonCandidateList *>(list.get())) {
                selected = rows->globalCursorIndex();
            }
        }
        if (process(ic, symbol, shift, selected)) {
            event.filterAndAccept();
        }
    }

    bool process(InputContext &ic, const std::string &symbol, bool shift, int selected) {
        auto &session = *ic.propertyFor(&sessions_);
        session.pendingShift = FcitxKey_None;
        const auto revision = ++session.revision;
        auto &state = session.state;
        const bool fresh = !state;
        if (fresh) {
            // A running composition keeps its page boundaries and correction mode.
            const int size = *config_.pageSize;
            const int pageSize =
                size ? size : manager_->instance()->globalConfig().defaultPageSize();
            state.reset(xhim_create(pageSize, *config_.correct));
            if (!session.history) {
                session.history.reset(xhim_history_create());
            }
        }
        const auto context = fresh && !session.stale ? preceding(ic) : std::nullopt;
        View view{};
        if (!xhim_key(model_.get(), state.get(), session.history.get(), symbol.c_str(), shift,
                      context ? context->c_str() : nullptr, selected, &view)) {
            if (fresh) {
                state.reset();
            }
            session.edit();
            return false;
        }

        auto &panel = ic.inputPanel();
        panel.reset();
        if (view.preedit.len) {
            render(ic, view);
        } else {
            // Detach before a client callback can reset or destroy this context.
            auto finished = std::move(state);
            if (view.commit.len) {
                const auto id = ic.uuid();
                session.stale = true; // The client can refresh it inside the callback.
                ic.commitString(view.commit.copy());
                // A reset, new key or privacy change may have happened in the callback.
                if (manager_->findByUUID(id) != &ic) {
                    return true;
                }
                if (session.revision == revision && !restricted(ic)) {
                    xhim_committed(model_.get(), finished.get(), session.history.get());
                }
            }
        }
        update(ic);
        return true;
    }

private:
    friend class WordActions;

    void applyConfig(const XhimConfig &next) {
        const bool changed = *config_.shiftSwitch != *next.shiftSwitch;
        config_ = next;
        if (!changed || !manager_) {
            return;
        }
        // A previous English session must not leave an editor stuck in passthrough.
        manager_->foreach([this](InputContext *ic) {
            auto &session = *ic->propertyFor(&sessions_);
            session.pendingShift = FcitxKey_None;
            if (std::exchange(session.english, false) && ic->hasFocus() &&
                manager_->instance()->inputMethodEngine(ic) == this) {
                ic->updateUserInterface(UserInterfaceComponent::StatusArea);
            }
            return true;
        });
    }

    bool xhimFirst() const {
        const auto &group = manager_->instance()->inputMethodManager().currentGroup();
        const auto &methods = group.inputMethodList();
        return !methods.empty() && methods.front().name() == "xhim";
    }

    void handleShift(KeyEvent &event) {
        auto &ic = *event.inputContext();
        auto &session = *ic.propertyFor(&sessions_);
        const auto key = event.origKey();
        const auto sym = key.sym();
        auto &pending = session.pendingShift;
        if (sym != FcitxKey_Shift_L && sym != FcitxKey_Shift_R) {
            if (!event.isRelease()) {
                pending = FcitxKey_None;
            }
            return;
        }
        // Fcitx switches to the first entry. Use an internal mode if that is us.
        const bool local = xhimFirst();
        if ((!local && !session.state) || !ic.hasFocus() ||
            key.states().unset(KeyState::Shift).testAny(KeyState::SimpleMask) ||
            manager_->instance()->inputMethodEngine(&ic) != this) {
            pending = FcitxKey_None;
            return;
        }
        // Keep Shift transparent to the client in private fields. Otherwise
        // AltTrigger can switch away from XHIM after returning from another IM.
        if (restricted(ic)) {
            pending = FcitxKey_None;
            event.filter();
            return;
        }
        // Bypass the global switch but pass both modifier events to the client.
        if (!event.isRelease()) {
            event.filter();
            if (!key.states().test(KeyState::Repeat)) {
                pending = pending == FcitxKey_None || pending == sym ? sym : FcitxKey_None;
            }
            return;
        }
        if (std::exchange(pending, FcitxKey_None) != sym) {
            return;
        }
        event.filter();
        const auto context = ic.watch();
        if (session.state) {
            // Committing can synchronously switch focus or destroy the context.
            if (!process(ic, Key::keySymToString(sym), false, -1) || !local ||
                !context.isValid() || !ic.hasFocus() || restricted(ic) || session.state ||
                !xhimFirst() || manager_->instance()->inputMethodEngine(&ic) != this) {
                return;
            }
        }
        // Keep literal commits and suppress Fcitx's global switch even when
        // the user has disabled the transition to English.
        if (!*config_.shiftSwitch) {
            return;
        }
        session.english = !session.english;
        ic.updateUserInterface(UserInterfaceComponent::StatusArea);
        if (context.isValid()) {
            manager_->instance()->showInputMethodInformation(&ic);
        }
    }

    void clear(InputContext &ic) {
        auto &session = *ic.propertyFor(&sessions_);
        session.pendingShift = FcitxKey_None;
        if (restricted(ic)) {
            session.stale = true;
            ++session.revision;
            session.history.reset();
        } else {
            session.edit();
        }
        if (session.state) {
            session.state.reset();
            ic.inputPanel().reset();
            update(ic);
        }
    }

    void render(InputContext &ic, const View &view) {
        auto &panel = ic.inputPanel();
        auto value = view.preedit.copy();
        Text preedit;
        const auto base = TextFormatFlags(TextFormatFlag::Underline) | TextFormatFlag::DontCommit;
        preedit.append(value.substr(0, view.start), base);
        if (view.start < view.end) {
            preedit.append(value.substr(view.start, view.end - view.start),
                           base | TextFormatFlag::HighLight);
        }
        preedit.append(value.substr(view.end), base);
        preedit.setCursor(static_cast<int>(view.cursor));
        if (ic.isPreeditEnabled() && ic.capabilityFlags().test(CapabilityFlag::Preedit)) {
            panel.setClientPreedit(preedit);
        } else {
            panel.setPreedit(preedit);
        }
        if (view.digits) {
            panel.setAuxUp(Text("123"));
        }
        if (!view.count) {
            return;
        }
        auto list = std::make_unique<CommonCandidateList>();
#if __has_include(<fcitx/candidateaction.h>)
        list->setActionableImpl(std::make_unique<WordActions>(ic));
#endif
        list->setPageSize(view.pageSize);
        list->setCursorPositionAfterPaging(CursorPositionAfterPaging::ResetToFirst);
        if (!view.digits) {
            KeyList numbers;
            for (size_t i = 0; i < view.pageSize; ++i) {
                numbers.emplace_back(static_cast<KeySym>(FcitxKey_0 + (i + 1) % 10));
            }
            list->setSelectionKey(numbers);
        }
        for (size_t i = 0; i < view.count; ++i) {
            list->append<Word>(*this, *list, static_cast<int>(i), view.choices[i].copy());
        }
        list->setPage(static_cast<int>(view.highlighted / view.pageSize));
        list->setGlobalCursorIndex(static_cast<int>(view.highlighted));
        panel.setCandidateList(std::move(list));
    }

    ModelPtr model_;
    XhimConfig config_;
    InputContextManager *manager_ = nullptr;
    SimpleInputContextPropertyFactory<Session> sessions_;
    std::unique_ptr<HandlerTableEntry<EventHandler>> shift_;
    std::unique_ptr<HandlerTableEntry<EventHandler>> surrounding_;
    std::unique_ptr<HandlerTableEntry<EventHandler>> preedit_;
    std::unique_ptr<HandlerTableEntry<EventHandler>> privacy_;
};

#if __has_include(<fcitx/candidateaction.h>)
bool WordActions::hasAction(const CandidateWord &candidate) const {
    auto *ic = context_.get();
    auto *word = dynamic_cast<const Word *>(&candidate);
    if (!ic || !ic->hasFocus() || restricted(*ic) || !word ||
        ic->inputPanel().candidateList().get() != &word->list_ ||
        word->list_.toActionable() != this) {
        return false;
    }
    auto &state = ic->propertyFor(&word->engine_.sessions_)->state;
    return state && xhim_custom_word(state.get(), word->index_);
}

void WordActions::triggerAction(const CandidateWord &candidate, int id) {
    if (id != Remove || !hasAction(candidate)) {
        return;
    }
    const auto &word = static_cast<const Word &>(candidate);
    auto &ic = *context_.get();
    const auto list = ic.inputPanel().candidateList(); // Retain this action across reset.
    auto &engine = word.engine_;
    auto &session = *ic.propertyFor(&engine.sessions_);
    View view{};
    if (!xhim_remove_custom_word(engine.model_.get(), session.state.get(), word.index_, &view)) {
        FCITX_WARN() << "XHIM: custom word changed or could not be removed";
    }
    if (view.preedit.len) {
        ++session.revision;
        session.pendingShift = FcitxKey_None;
        ic.inputPanel().reset();
        engine.render(ic, view);
        update(ic);
    }
}
#endif

void Word::select(InputContext *ic) const {
    if (!ic || !ic->hasFocus() || restricted(*ic)) {
        return;
    }
    // Keep the clicked row alive through the panel update. Ignore stale clicks.
    const auto list = ic->inputPanel().candidateList();
    if (list.get() == &list_) {
        // A click on the first row explicitly chooses its spelling and case.
        engine_.process(*ic, "XhimCandidate", false, index_);
    }
}

class Factory final : public AddonFactory {
public:
    AddonInstance *create(AddonManager *manager) override {
        const auto &paths = Paths::global();
        const std::filesystem::path file = paths.locate(PackageData, "xhim/lm.int8.safetensors");
        if (file.empty()) {
            FCITX_ERROR() << "XHIM model not found";
            return nullptr;
        }
        auto user = std::filesystem::path(paths.userDirectory(PackageData)) / "xhim";
        ModelPtr model(xhim_load(file.parent_path().c_str(), user.c_str()), xhim_unload);
        if (!model) {
            FCITX_ERROR() << "Cannot load XHIM model";
            return nullptr;
        }
        auto engine = std::make_unique<Xhim>(std::move(model));
        if (!engine->attach(*manager->instance())) {
            return nullptr;
        }
        return engine.release();
    }
};
} // namespace

extern "C" fcitx::AddonFactory *xhim_factory() {
    static Factory factory;
    return &factory;
}
