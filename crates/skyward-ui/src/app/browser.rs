//! The browser page: the address it reads, the links it goes on with, and
//! the pages it walks back and forward through.

use super::*;

impl App {
    /// The page the browser read, as the runtime tells it.
    pub fn browser_read(&mut self, page: skyward_net::page::Page) {
        self.state.browsing = Browsing::Read(page);
        self.refresh();
    }

    /// The page that could not be read, and why.
    pub fn browser_failed(&mut self, why: String) {
        self.state.browsing = Browsing::Failed(why);
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;
    use skyward_net::page::{Link, Page};

    fn page(url: &str, title: &str, links: &[(&str, &str)]) -> Page {
        Page {
            url: url.into(),
            title: title.into(),
            text: vec!["words".into()],
            links: links.iter().map(|(text, url)| Link { text: (*text).into(), url: (*url).into() }).collect(),
        }
    }

    #[test]
    fn the_browser_is_reached_from_the_tools_page() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Advanced, W, H, PPD);
        tap(&mut app, &f, &i, Action::Open(Screen::Browser));
        assert_eq!(app.screen(), Screen::Browser);
    }

    #[test]
    fn an_address_typed_is_read_from_the_web() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        for c in "example.com".chars() {
            app.act(Action::Type(Cap::Char(c)), 0);
        }
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseGo), vec![Effect::Browse("https://example.com".into())]);
        assert!(app.browsing(), "the page says it is opening");
        assert_eq!(app.state.trail, ["https://example.com"], "the page read is the first of the pages seen");
    }

    #[test]
    fn an_address_with_nothing_in_it_is_not_read() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        assert!(tap(&mut app, &f, &i, Action::BrowseGo).is_empty());
        assert!(!app.browsing(), "nothing is under way");
    }

    #[test]
    fn return_reads_the_page_and_then_stops_the_reading() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        app.state.browse_url = "https://example.com/a".into();
        assert_eq!(app.act(Action::Type(Cap::Enter), 0), vec![Effect::Browse("https://example.com/a".into())]);
        assert_eq!(app.act(Action::Type(Cap::Enter), 0), vec![Effect::StopBrowse], "the same key stops the reading it started");
    }

    #[test]
    fn a_link_goes_on_and_back_comes_back_to_the_page_before() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        app.state.browse_url = "https://example.com/".into();
        app.act(Action::BrowseGo, 0);
        app.browser_read(page("https://example.com/", "First", &[("Next", "https://example.com/next")]));
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseLink(0)), vec![Effect::Browse("https://example.com/next".into())]);
        app.browser_read(page("https://example.com/next", "Second", &[]));
        assert_eq!(app.state.trail, ["https://example.com/", "https://example.com/next"]);
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseBack), vec![Effect::Browse("https://example.com/".into())]);
        app.browser_read(page("https://example.com/", "First", &[("Next", "https://example.com/next")]));
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseForward), vec![Effect::Browse("https://example.com/next".into())]);
        // A link taken from a page gone back to gives up what was ahead.
        tap(&mut app, &f, &i, Action::BrowseBack);
        app.browser_read(page("https://example.com/", "First", &[("Elsewhere", "https://example.com/other")]));
        tap(&mut app, &f, &i, Action::BrowseLink(0));
        assert_eq!(app.state.trail, ["https://example.com/", "https://example.com/other"]);
        assert_eq!(app.state.trail_at, 1);
    }

    #[test]
    fn the_page_shown_is_offered_to_the_download_page() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        app.browser_read(page("https://example.com/fw.zip", "Firmware", &[]));
        tap(&mut app, &f, &i, Action::BrowseDownload);
        assert_eq!((app.screen(), app.state.fetch_url.as_str()), (Screen::Fetch, "https://example.com/fw.zip"));
    }

    #[test]
    fn a_page_that_could_not_be_read_says_why_and_the_page_can_be_left() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Advanced, W, H, PPD);
        tap(&mut app, &f, &i, Action::Open(Screen::Browser));
        app.state.browsing = Browsing::Loading;
        app.state.browse_url = "https://example.com/".into();
        app.browser_failed("the server answered 404".into());
        app.frame(&f, &i);
        let frame = format!("{:?}", app.frame(&f, &i).hits.iter().map(|h| h.action).collect::<Vec<_>>());
        assert!(frame.contains("BrowseGo"), "the page can be read again: {frame}");
        tap_back(&mut app, &f, &i, 10);
        assert_eq!(app.screen(), Screen::Advanced);
    }

    #[test]
    fn the_buttons_clear_empties_the_address_and_leaves_the_search_alone() {
        let mut app = App::new(Screen::Browser, W, H, PPD);
        app.state.browse_url = "https://example.com/a".into();
        app.state.search = "files".into();
        app.act(Action::ClearSearch, 0);
        assert_eq!((app.state.browse_url.as_str(), app.state.search.as_str()), ("", "files"));
        let mut app = App::new(Screen::Fetch, W, H, PPD);
        app.state.fetch_url = "https://example.com/fw.zip".into();
        app.state.search = "files".into();
        app.act(Action::ClearSearch, 0);
        assert_eq!((app.state.fetch_url.as_str(), app.state.search.as_str()), ("", "files"));
    }

    #[test]
    fn the_tools_page_is_as_tall_as_its_last_section_so_it_scrolls() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Advanced, W, H, PPD);
        let (height, scroll, logs) = {
            let frame = app.frame(&f, &i);
            let logs = frame.hits.iter().find(|h| h.action == Action::Open(Screen::Logs)).map(|h| h.rect).expect("the logs are offered");
            (frame.canvas.h, app.max_scroll(), logs)
        };
        // One screen of canvas would cut the last card off, with nothing to
        // scroll to: the page is laid out as tall as its content.
        assert!(height > H, "the grouped page is taller than one screen: {height}");
        assert!(scroll > 0.0, "the page scrolls to its end");
        assert!(logs.y + logs.h <= height as f32, "the last card is inside the page");
    }

    #[test]
    fn the_keyboard_stands_only_while_the_address_is_typed() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        let keys = |app: &mut App| app.frame(&f, &i).hits.iter().any(|h| matches!(h.action, Action::Type(_)));
        assert!(!keys(&mut app), "the page opens without the keyboard over it");
        assert!(app.frame(&f, &i).hits.iter().any(|h| h.action == Action::BrowseEdit), "the address is tapped to be typed");
        tap(&mut app, &f, &i, Action::BrowseEdit);
        assert!(keys(&mut app), "typing brings the keyboard up");
        app.state.browse_url = "https://example.com/".into();
        tap(&mut app, &f, &i, Action::BrowseGo);
        assert!(!keys(&mut app), "the page read puts the keyboard down");
        assert!(!app.state.browse_typing);
    }

    #[test]
    fn a_long_page_scrolls_instead_of_being_cut_off() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        let text: Vec<String> = (0..120).map(|k| format!("line {k}")).collect();
        app.browser_read(Page { url: "https://example.com/long".into(), title: "Long".into(), text, links: Vec::new() });
        let (height, scroll) = {
            let frame = app.frame(&f, &i);
            (frame.canvas.h, app.max_scroll())
        };
        assert!(height > H, "the page is taller than the screen: {height}");
        assert!(scroll > 0.0, "and it scrolls");
    }

    #[test]
    fn words_in_the_field_are_searched_for_and_an_address_is_opened() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        app.state.browse_url = "怎么刷 recovery".into();
        assert_eq!(
            tap(&mut app, &f, &i, Action::BrowseGo),
            vec![Effect::Browse("https://www.bing.com/search?q=%E6%80%8E%E4%B9%88%E5%88%B7%20recovery".into())],
            "words are searched for, not taken as a host"
        );
        let mut app = App::new(Screen::Browser, W, H, PPD);
        app.state.browse_url = "example.com/a".into();
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseGo), vec![Effect::Browse("https://example.com/a".into())]);
    }

    #[test]
    fn the_page_it_opens_with_offers_the_shortcuts_and_what_was_read_lately() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Browser, W, H, PPD);
        let frame = app.frame(&f, &i);
        let shortcut = frame.hits.iter().find(|h| h.action == Action::BrowseShortcut(0)).map(|h| h.rect).expect("a shortcut is offered");
        assert!(frame.hits.iter().any(|h| h.action == Action::BrowseHome), "the home is offered");
        assert!(shortcut.y + shortcut.h <= frame.canvas.h as f32);
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseShortcut(0)), vec![Effect::Browse(SHORTCUTS[0].1.into())]);
        app.browser_read(page(SHORTCUTS[0].1, "Skyward", &[]));
        // The page read is offered again on the page with nothing open, and
        // opening it from there reads it once more.
        tap(&mut app, &f, &i, Action::BrowseHome);
        assert_eq!(app.state.browsing, Browsing::Idle);
        assert_eq!(app.state.recent(), [SHORTCUTS[0].1]);
        assert!(app.frame(&f, &i).hits.iter().any(|h| h.action == Action::BrowseRecent(0)), "the page read is offered again");
        assert_eq!(tap(&mut app, &f, &i, Action::BrowseRecent(0)), vec![Effect::Browse(SHORTCUTS[0].1.into())]);
    }

    #[test]
    fn every_tool_of_the_tools_page_is_still_there_once_grouped() {
        let (f, i) = (fonts(), info());
        let mut app = App::new(Screen::Advanced, W, H, PPD);
        let actions: Vec<String> = app.frame(&f, &i).hits.iter().map(|h| format!("{:?}", h.action)).collect();
        for tool in [
            "Open(Decrypt)",
            "Open(Mount)",
            "Open(Filesystems)",
            "FilesOtg",
            "Open(Relabel)",
            "Open(Browser)",
            "Open(Serve)",
            "Open(Fetch)",
            "Open(Terminal)",
            "Open(Apps)",
            "Open(Avb)",
            "Open(Update)",
            "Open(Logs)",
        ] {
            assert!(actions.iter().any(|a| a == tool), "{tool} is offered on the grouped page: {actions:?}");
        }
        assert_eq!(actions.len(), 13, "no tool is offered twice");
    }
}