//! The login window: one web page in WebKitGTK. It ends when the page goes to a URL that
//! starts with the redirect prefix, and writes one `Answer` line on stdout.
//!
//! This is a separate binary so that `zwift-bootstrap` starts on a computer without
//! WebKitGTK, and so that no GTK thread or WebKit process lives in the process that becomes
//! Wine. It knows nothing about Zwift: it gets the URL and the prefix as arguments.

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;

use clap::Parser;
use gtk::prelude::*;
use webkit2gtk::{
    HardwareAccelerationPolicy, NavigationPolicyDecision, NavigationPolicyDecisionExt, NetworkError,
    PolicyDecisionExt, PolicyDecisionType, SettingsExt, URIRequestExt, WebContext, WebView, WebViewExt,
};
use zwift_bootstrap::login_window::Answer;

#[derive(Parser)]
#[command(name = "zwift-bootstrap-login", version)]
struct Cli {
    url: String,
    redirect_prefix: String,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    println!("{}", show(&cli.url, &cli.redirect_prefix).to_line());
    ExitCode::SUCCESS
}

fn show(url: &str, redirect_prefix: &str) -> Answer {
    gtk::glib::set_prgname(Some("zwift-bootstrap"));
    if gtk::init().is_err() {
        return Answer::NoDisplay;
    }
    let answer = Rc::new(RefCell::new(None::<Answer>));
    let finish = {
        let answer = Rc::clone(&answer);
        move |found: Answer| {
            if answer.borrow().is_none() {
                *answer.borrow_mut() = Some(found);
                gtk::main_quit();
            }
        }
    };

    // Ephemeral: no cookie and no cache on disk. The session file is the only secret.
    let context = WebContext::new_ephemeral();
    let view = WebView::with_context(&context);
    if let Some(settings) = WebViewExt::settings(&view) {
        // A login form needs no GPU, and the GPU path can show a blank window on NVIDIA.
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
    }

    let prefix = redirect_prefix.to_owned();
    let found = finish.clone();
    view.connect_decide_policy(move |_, decision, kind| {
        if kind != PolicyDecisionType::NavigationAction {
            return false;
        }
        let Some(navigation) = decision.downcast_ref::<NavigationPolicyDecision>() else { return false };
        let uri = navigation.navigation_action().and_then(|action| action.request()).and_then(|r| r.uri());
        match uri {
            Some(uri) if uri.starts_with(&prefix) => {
                decision.ignore();
                found(Answer::Redirect(uri.to_string()));
                true
            }
            _ => false,
        }
    });

    // The second catch of the redirect: the prefix host does not resolve.
    let prefix = redirect_prefix.to_owned();
    let found = finish.clone();
    view.connect_load_failed(move |_, _, uri, error| {
        if uri.starts_with(&prefix) {
            found(Answer::Redirect(uri.to_owned()));
        } else if !error.matches(NetworkError::Cancelled) {
            found(Answer::Unreachable(error.to_string()));
        }
        false
    });

    view.connect_create(|_, _| None);

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title("Zwift login");
    window.set_icon_name(Some("zwift-bootstrap"));
    window.set_default_size(1024, 768);
    window.add(&view);
    window.connect_delete_event(move |_, _| {
        finish(Answer::Closed);
        gtk::glib::Propagation::Proceed
    });
    view.load_uri(url);
    window.show_all();
    gtk::main();
    answer.take().unwrap_or(Answer::Closed)
}
