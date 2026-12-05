//! Shell and the one page: pick a user, share notes, watch which tab updates.

use leptos::hydration::{AutoReload, HydrationScripts};
use leptos::prelude::*;
use leptos_router::components::{Route, Router, Routes};
use leptos_router::hooks::use_query_map;
use leptos_router::StaticSegment;

use crate::notes::{my_notes, share_note, DemoUser};

/// HTML shell for SSR.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <title>"quickstart-gated"</title>
                <AutoReload options=options.clone() />
                <HydrationScripts options=options />
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

/// Root router.
#[component]
pub fn App() -> impl IntoView {
    view! {
        <Router>
            <nav>
                <a href="/?user=alice">"alice"</a>" | "
                <a href="/?user=bob">"bob"</a>
            </nav>
            <Routes fallback=move || view! { <p>"Not found"</p> }>
                <Route path=StaticSegment("") view=NotesPage/>
            </Routes>
        </Router>
    }
}

fn set_user_cookie(user: &str) {
    #[cfg(all(feature = "hydrate", target_arch = "wasm32"))]
    {
        use leptos::web_sys;
        use wasm_bindgen::JsCast;
        if let Some(document) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.dyn_into::<web_sys::HtmlDocument>().ok())
        {
            let _ = document.set_cookie(&format!("demo_user={user}; path=/"));
        }
    }
    let _ = user;
}

#[component]
fn NotesPage() -> impl IntoView {
    let user = use_query_map()
        .get_untracked()
        .get("user")
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "alice".to_owned());
    provide_context(DemoUser(user.clone()));
    set_user_cookie(&user);

    // One socket for the page, whole topic (no key). The server only sends this tab the
    // events its delivery gate allows for this user.
    let sub = photon_leptos::provide_photon_subscription("/ws/notes", Signal::stored(None));
    let notes = Resource::new(move || sub.trigger.get(), move |_| my_notes());

    let share = move |to: &'static str| {
        move |_| {
            leptos::task::spawn_local(async move {
                let _ = share_note(to.to_owned()).await;
            });
        }
    };

    view! {
        <h1>"Signed in as "{user}</h1>
        <p>"Open alice and bob in two tabs. Sharing with bob updates only bob's tab."</p>
        <button type="button" on:click=share("alice")>"Share a note with alice"</button>
        <button type="button" on:click=share("bob")>"Share a note with bob"</button>
        <p>"Live updates received: "<strong data-testid="updates">{move || sub.trigger.get()}</strong></p>
        <Suspense fallback=move || view! { <p>"Loading…"</p> }>
            {move || notes.get().map(|result| match result {
                Ok(list) => view! {
                    <ul data-testid="notes">
                        {list.into_iter().map(|n| view! { <li>{n.id}" from "{n.from}</li> }).collect_view()}
                    </ul>
                }.into_any(),
                Err(err) => view! { <p>{err.to_string()}</p> }.into_any(),
            })}
        </Suspense>
    }
}
