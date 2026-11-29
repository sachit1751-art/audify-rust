use std::fmt;

/// The app's persistent bottom-level destinations. Search is a full page but is not a tab-bar item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppTab {
    #[default]
    Home,
    Explore,
    Library,
    Settings,
}

/// Typed route equivalents for the existing Android app's overlay/page stack.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AppRoute {
    Search,
    NowPlaying,
    PlayerQueue,
    Lyrics,
    Settings,
    AccountScrobbling,
    Sources,
    WearOs,
    ListenTogether,
    Equalizer,
    Replay,
    History,
    Favorites,
    Discord,
    Spotify,
    Downloads,
    SmartPlaylists,
    SmartPlaylistCreate,
    SmartPlaylistDetail { playlist_id: String },
    LocalPlaylist { playlist_id: i64 },
    Podcasts { initial_show: Option<String> },
    LibraryShowAll { shelf_id: String },
    ArtistShelf { browse_id: String, shelf_id: String },
    Moods,
    SettingsSection { category: String },
    SettingsChoice { choice: String },
    EqualizerPresets,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteEntry {
    pub id: u64,
    pub route: AppRoute,
    /// Number of release/detail pages that were open when this route was pushed.
    pub detail_depth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppDestination {
    Tab(AppTab),
    Route(RouteEntry),
    Release { browse_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackAction {
    DetailPopped,
    RoutePopped,
    AtRoot,
}

/// One ordered navigation model for tabs, overlay routes, and release/detail pages.
#[derive(Clone, Debug)]
pub struct AppNavigator {
    selected_tab: AppTab,
    routes: Vec<RouteEntry>,
    details: Vec<String>,
    next_id: u64,
}

impl Default for AppNavigator {
    fn default() -> Self {
        Self {
            selected_tab: AppTab::Home,
            routes: Vec::new(),
            details: Vec::new(),
            next_id: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |duration| {
                    duration.as_millis().min(u64::MAX as u128) as u64
                }),
        }
    }
}

impl AppNavigator {
    pub fn selected_tab(&self) -> AppTab {
        self.selected_tab
    }
    pub fn routes(&self) -> &[RouteEntry] {
        &self.routes
    }
    pub fn detail_stack(&self) -> &[String] {
        &self.details
    }
    pub fn visible_entry(&self) -> Option<&RouteEntry> {
        self.routes
            .last()
            .filter(|entry| self.details.len() <= entry.detail_depth)
    }
    pub fn visible_route(&self) -> Option<&AppRoute> {
        self.visible_entry().map(|entry| &entry.route)
    }
    pub fn contains(&self, route: &AppRoute) -> bool {
        self.routes.iter().any(|entry| &entry.route == route)
    }

    /// Selects a tab as a fresh start, clearing all routes and release pages.
    pub fn select_tab(&mut self, tab: AppTab) {
        self.routes.clear();
        self.details.clear();
        self.selected_tab = tab;
    }

    /// Opens a route above the current destination. A route already visible is not duplicated.
    pub fn push(&mut self, route: AppRoute) -> u64 {
        if self.visible_route() == Some(&route) {
            return self.routes.last().map_or(0, |entry| entry.id);
        }
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.routes.push(RouteEntry {
            id,
            route,
            detail_depth: self.details.len(),
        });
        id
    }

    pub fn push_all(&mut self, routes: impl IntoIterator<Item = AppRoute>) {
        let routes: Vec<_> = routes.into_iter().collect();
        if routes.is_empty() || self.visible_route() == routes.last() {
            return;
        }
        for route in routes {
            self.push(route);
        }
    }

    pub fn open_detail(&mut self, browse_id: impl Into<String>) {
        self.details.push(browse_id.into());
    }

    /// A route opened before a release remains underneath it. Back always removes the top layer.
    pub fn pop(&mut self) -> BackAction {
        if self.details.len() > self.routes.last().map_or(0, |entry| entry.detail_depth) {
            self.details.pop();
            return BackAction::DetailPopped;
        }
        if self.routes.pop().is_some() {
            BackAction::RoutePopped
        } else {
            BackAction::AtRoot
        }
    }

    pub fn clear(&mut self) {
        self.routes.clear();
        self.details.clear();
    }

    pub fn reset(&mut self, routes: impl IntoIterator<Item = AppRoute>) {
        self.clear();
        for route in routes {
            self.push(route);
        }
    }

    /// Keep route depth markers valid when a release disappears without a back press.
    pub fn on_detail_stack_shrunk(&mut self, depth: usize) {
        self.details.truncate(depth);
        for entry in &mut self.routes {
            if entry.detail_depth > depth {
                entry.detail_depth = depth;
            }
        }
    }

    pub fn destination(&self) -> AppDestination {
        if let Some(entry) = self.visible_entry() {
            AppDestination::Route(entry.clone())
        } else if let Some(browse_id) = self.details.last() {
            AppDestination::Release {
                browse_id: browse_id.clone(),
            }
        } else {
            AppDestination::Tab(self.selected_tab)
        }
    }
}

impl fmt::Display for AppTab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_detail_then_route_preserves_the_order_for_back() {
        let mut nav = AppNavigator::default();
        nav.open_detail("album:one");
        nav.push(AppRoute::Settings);
        assert_eq!(
            nav.destination(),
            AppDestination::Route(nav.routes()[0].clone())
        );
        assert_eq!(nav.pop(), BackAction::RoutePopped);
        assert_eq!(
            nav.destination(),
            AppDestination::Release {
                browse_id: "album:one".into()
            }
        );
        assert_eq!(nav.pop(), BackAction::DetailPopped);
        assert_eq!(nav.destination(), AppDestination::Tab(AppTab::Home));
    }

    #[test]
    fn detail_opened_from_route_is_popped_before_its_parent_route() {
        let mut nav = AppNavigator::default();
        nav.push(AppRoute::Settings);
        nav.push(AppRoute::Sources);
        nav.open_detail("artist:two");
        assert_eq!(
            nav.destination(),
            AppDestination::Release {
                browse_id: "artist:two".into()
            }
        );
        assert_eq!(nav.pop(), BackAction::DetailPopped);
        assert_eq!(nav.visible_route(), Some(&AppRoute::Sources));
        assert_eq!(nav.pop(), BackAction::RoutePopped);
        assert_eq!(nav.visible_route(), Some(&AppRoute::Settings));
    }

    #[test]
    fn repeated_push_of_visible_route_does_not_duplicate_it() {
        let mut nav = AppNavigator::default();
        let first = nav.push(AppRoute::Settings);
        let second = nav.push(AppRoute::Settings);
        assert_eq!(first, second);
        assert_eq!(nav.routes().len(), 1);
    }

    #[test]
    fn search_and_now_playing_are_routes_above_the_primary_tabs() {
        let mut nav = AppNavigator::default();
        assert_eq!(nav.selected_tab(), AppTab::Home);
        nav.push(AppRoute::Search);
        nav.push(AppRoute::NowPlaying);
        assert_eq!(nav.visible_route(), Some(&AppRoute::NowPlaying));
        assert_eq!(nav.pop(), BackAction::RoutePopped);
        assert_eq!(nav.visible_route(), Some(&AppRoute::Search));
        assert_eq!(nav.pop(), BackAction::RoutePopped);
        assert_eq!(nav.destination(), AppDestination::Tab(AppTab::Home));
    }

    #[test]
    fn selecting_tab_clears_routes_and_release_pages() {
        let mut nav = AppNavigator::default();
        nav.push(AppRoute::Settings);
        nav.open_detail("album:three");
        nav.select_tab(AppTab::Library);
        assert_eq!(nav.destination(), AppDestination::Tab(AppTab::Library));
        assert!(nav.routes().is_empty());
        assert!(nav.detail_stack().is_empty());
    }

    #[test]
    fn shrinking_detail_stack_rebases_routes() {
        let mut nav = AppNavigator::default();
        nav.open_detail("album:one");
        nav.push(AppRoute::Settings);
        nav.open_detail("artist:two");
        nav.on_detail_stack_shrunk(0);
        assert_eq!(
            nav.destination(),
            AppDestination::Route(nav.routes()[0].clone())
        );
        assert_eq!(nav.pop(), BackAction::RoutePopped);
    }
}
