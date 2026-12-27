#!/usr/bin/env python3
"""Real Qt widgets; log QInputMethodEvent before Qt applies it."""
import json
import os
import sys
qt5 = "--qt5" in sys.argv
if qt5:
    sys.argv.remove("--qt5")
    from PyQt5 import QtCore, QtGui, QtWidgets
else:
    from PySide6 import QtCore, QtGui, QtWidgets


def log(kind, **values):
    print(json.dumps({"event": kind, **values}, ensure_ascii=False), flush=True)


class Events(QtCore.QObject):
    def eventFilter(self, obj, event):
        if event.type() == QtCore.QEvent.Type.InputMethod:
            log("ime", widget=obj.objectName(), preedit=event.preeditString(),
                commit=event.commitString(), replacement_start=event.replacementStart(),
                replacement_length=event.replacementLength(),
                attributes=[{"type": str(a.type), "start": a.start, "length": a.length}
                            for a in event.attributes()])
        return False


app = QtWidgets.QApplication(sys.argv)
window = QtWidgets.QWidget()
window.setWindowTitle("XHIM Qt 6 desktop probe")
layout = QtWidgets.QVBoxLayout(window)
layout.addWidget(QtWidgets.QLabel("QLineEdit / QPlainTextEdit / password — synthetic text only"))
line = QtWidgets.QLineEdit()
line.setObjectName("QLineEdit")
text = QtWidgets.QPlainTextEdit()
text.setObjectName("QPlainTextEdit")
events = Events(window)
for widget in (line, text):
    layout.addWidget(widget)
    widget.installEventFilter(events)
line.textChanged.connect(lambda value: log("text", widget="QLineEdit", text=value,
                                          cursor_utf16=line.cursorPosition()))
text.textChanged.connect(lambda: log("text", widget="QPlainTextEdit", text=text.toPlainText(),
                                    cursor_utf16=text.textCursor().position()))
password = QtWidgets.QLineEdit()
password.setEchoMode(QtWidgets.QLineEdit.Password if qt5 else QtWidgets.QLineEdit.EchoMode.Password)
password.setPlaceholderText("Password: verify IM bypass visually; content is not logged")
layout.addWidget(password)


def seed():
    prefix = "前文🙂𠮷e\u0301生成式"
    line.setText(prefix + "后文")
    line.setFocus()
    line.setCursorPosition(len(prefix.encode("utf-16-le")) // 2)


button = QtWidgets.QPushButton("Seed Unicode surrounding text in QLineEdit")
button.clicked.connect(seed)
layout.addWidget(button)
log("environment", qt=QtCore.qVersion(), binding="PyQt5" if qt5 else "PySide6",
    platform=QtGui.QGuiApplication.platformName(),
    QT_IM_MODULE=os.getenv("QT_IM_MODULE"), QT_IM_MODULES=os.getenv("QT_IM_MODULES"),
    XDG_SESSION_TYPE=os.getenv("XDG_SESSION_TYPE"))
window.resize(720, 400)
window.show()
sys.exit(app.exec())
