//! Everything that can be bound to a key.

use gpui::actions;

actions!(
    rain,
    [
        /// Opens a tab in the current directory.
        NewTab,
        /// Closes the current pane, and the tab with its last one.
        ClosePane,
        /// Closes the current tab with all of its panes.
        CloseTab,
        /// Opens a pane to the right.
        SplitRight,
        /// Opens a pane below.
        SplitDown,
        FocusLeft,
        FocusRight,
        FocusUp,
        FocusDown,
        /// Goes to the next pane.
        NextPane,
        /// Goes to the previous pane.
        PreviousPane,
        GrowLeft,
        GrowRight,
        GrowUp,
        GrowDown,
        /// Gives all panes the same size.
        EqualizePanes,
        /// Shows only the current pane, or all of them again.
        ZoomPane,
        /// Searches the output of commands.
        FindInOutput,
        /// Goes to the match above.
        FindOlder,
        /// Goes to the match below.
        FindNewer,
        /// Closes the find bar.
        CloseFind,
        /// Lets more of the desktop show through.
        MoreTransparent,
        /// Lets less of the desktop show through.
        LessTransparent,
        /// Goes to the next tab.
        NextTab,
        /// Goes to the previous tab.
        PreviousTab,
        /// Opens another window.
        NewWindow,
        /// Opens the settings tab.
        OpenSettings,
        /// Opens the settings file in a text editor.
        OpenSettingsFile,
        /// Looks for a newer version of Rain.
        CheckForUpdates,
        /// Tries out and picks a theme.
        PickTheme,
        /// Searches past commands.
        SearchHistory,
        /// Lists everything Rain can do.
        ShowCommands,
        /// Makes text larger.
        ZoomIn,
        /// Makes text smaller.
        ZoomOut,
        /// Puts text back to its set size.
        ZoomReset,
        /// Removes all finished blocks.
        ClearBlocks,
        /// Selects the block above.
        SelectOlderBlock,
        /// Selects the block below.
        SelectNewerBlock,
        /// Scrolls up a page.
        PageUp,
        /// Scrolls down a page.
        PageDown,
        /// Scrolls to the oldest output.
        ScrollToTop,
        /// Scrolls to the newest output, and stays with it.
        ScrollToBottom,
        /// Copies the selection or the selected block.
        Copy,
        /// Pastes from the clipboard.
        Paste,
        /// Quits Rain.
        Quit,
    ]
);

actions!(
    editor,
    [
        Complete,
        CompleteBack,
        OpenMenu,
        Submit,
        InsertNewline,
        Cancel,
        ClearLine,
        /// Stops the program that runs, as Ctrl-C does.
        Interrupt,
        DeleteOrExit,
        MoveUp,
        MoveDown,
        MoveLeft,
        MoveRight,
        MoveWordLeft,
        MoveWordRight,
        MoveLineStart,
        MoveLineEnd,
        MoveToStart,
        MoveToEnd,
        SelectLeft,
        SelectRight,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectAll,
        DeleteLeft,
        DeleteRight,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        DeleteToLineEnd,
        Cut,
        Yank,
        Undo,
        Redo,
    ]
);

actions!(palette, [Confirm, Customize, Dismiss, SelectNext, SelectPrevious]);

actions!(settings, [NextControl, PreviousControl, LeaveField]);

/// Goes to a tab by number, starting at 1. 9 is always the last one.
#[derive(Clone, PartialEq, Debug, gpui::Action)]
#[action(namespace = rain, no_json)]
pub struct GoToTab(pub usize);
