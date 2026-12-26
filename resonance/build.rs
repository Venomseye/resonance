use cxx_qt_build::CxxQtBuilder;

/// Headers with QObject classes (run through moc) and plain C++ sources.
const CPP: &[&str] = &[
    "cpp/theme.h",
    "cpp/theme.cpp",
    "cpp/widgets.h",
    "cpp/widgets.cpp",
    "cpp/covers.h",
    "cpp/covers.cpp",
    "cpp/models.h",
    "cpp/models.cpp",
    "cpp/delegates.h",
    "cpp/delegates.cpp",
    "cpp/lyricsview.h",
    "cpp/lyricsview.cpp",
    "cpp/playerbar.h",
    "cpp/playerbar.cpp",
    "cpp/panels.h",
    "cpp/mainwindow.h",
    "cpp/mainwindow.cpp",
    "cpp/main.cpp",
];

fn main() {
    println!("cargo:rerun-if-changed=resources.qrc");
    println!("cargo:rerun-if-changed=../data/icons");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    // MPRIS (media keys, desktop widgets) goes over D-Bus, so it is Linux only.
    let mpris: &[&str] = if windows { &[] } else { &["cpp/mpris.h"] };
    let mut b = CxxQtBuilder::new()
        .qt_module("Gui")
        .qt_module("Widgets")
        .file("src/bridge.rs")
        .qrc("resources.qrc")
        .cpp_files(CPP)
        .cpp_files(mpris);
    if !windows {
        b = b.qt_module("DBus");
    }
    // SAFETY: only adds an include path for our own C++ sources.
    b = unsafe {
        b.cc_builder(|cc| {
            cc.include("cpp");
            cc.flag_if_supported("-std=c++20");
        })
    };
    b.build();

    // MinGW's GNU ld resolves static archives left to right. cxx-qt emits the Qt
    // libraries before our generated C++ archive, so Gui/Widgets symbols used by
    // that archive stay undefined. Linking them again after it fixes the order.
    // Dependents first: Widgets needs Gui, Gui needs Core.
    if windows {
        for lib in ["Qt6Widgets", "Qt6Gui", "Qt6Core"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
