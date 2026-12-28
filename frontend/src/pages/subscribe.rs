use serde::Deserialize;
use shared::{
    CreateEventValidation, SubscriptionCheckout, SubscriptionResponse, SubscriptionUrlResponse,
};
use wasm_bindgen::UnwrapThrowExt;
use web_sys::HtmlInputElement;
use yew::{platform::spawn_local, prelude::*, suspense::use_future_with};
use yew_router::hooks::use_location;

use super::BASE_API;
use crate::fetch;

#[derive(Debug, Default, Deserialize)]
struct QueryParams {
    pub checkout: Option<String>,
    pub customer_email: Option<String>,
}

#[function_component]
pub fn Subscribe() -> Html {
    let location = use_location();

    let params: QueryParams = location
        .and_then(|loc| loc.query::<QueryParams>().ok())
        .unwrap_or_default();

    // Stripe sends existing subscribers back with their email; it proves nothing, so only
    // use it to pick the message and prefill the form
    let customer_email = params.customer_email;
    let checkout = params.checkout.map(SubscriptionCheckout::CheckoutId);

    // State for subscription URL response
    let url_response: UseStateHandle<Option<Result<SubscriptionUrlResponse, String>>> =
        use_state(|| None);

    // State for checkout response
    let response: UseStateHandle<Option<Result<SubscriptionResponse, String>>> = use_state(|| None);
    let copied = use_state(|| false);

    let _ = use_future_with(checkout.clone(), {
        let url_response = url_response.clone();
        let response = response.clone();

        |checkout| async move {
            if let Some(checkout) = (*checkout).clone() {
                let result = fetch::subscription_checkout(BASE_API, checkout)
                    .await
                    .map_err(|e| format!("{e:?}"));
                response.set(Some(result));
            } else {
                let result = fetch::subscription_url(BASE_API)
                    .await
                    .map_err(|e| format!("{e:?}"));
                url_response.set(Some(result));
            }
        }
    });

    if checkout.is_none()
        && let Some(email) = customer_email
    {
        let portal_url = url_response
            .as_ref()
            .and_then(|res| res.as_ref().ok())
            .and_then(|res| res.portal_url.clone());

        return html! {
            <div class="subscribe-success">
                <div class="title">{"You already have a subscription"}</div>
                <div class="instructions">
                    {"Use the URL you saved when subscribing to create premium events. "}
                    {"If you lost it, we can email it to you."}
                </div>
                <RecoverLink {email} />
                if let Some(portal_url) = portal_url {
                    <a href={portal_url}>
                        <button class="button-red">{"Manage Subscription"}</button>
                    </a>
                }
            </div>
        };
    }

    if checkout.is_none() {
        return match &*url_response {
            None => html! { <div>{"Loading..."}</div> },
            Some(Ok(res)) => html! {
                <>
                    <a href={res.url.clone()}>
                        <button class="button-red">{"Subscribe"}</button>
                    </a>
                    if let Some(portal_url) = &res.portal_url {
                        <a href={portal_url.clone()}>
                            <button class="button-red">{"Manage Subscription"}</button>
                        </a>
                    }
                    <div class="subscribe-success">
                        <div class="instructions">
                            {"Already subscribed but lost your link? We can email it to you."}
                        </div>
                        <RecoverLink />
                    </div>
                </>
            },
            Some(Err(e)) => html! {
                <div class="subscribe-success">
                    <div class="title">{"Subscription Not Available"}</div>
                    <div class="instructions">
                        {"Subscription feature is not configured. "}
                        {"Please create an active payment link in Stripe."}
                    </div>
                    <div style="margin-top: 20px; color: #666; font-size: 12px;">
                        {format!("Error: {}", e)}
                    </div>
                    <div class="instructions">
                        {"Already subscribed but lost your link? We can email it to you."}
                    </div>
                    <RecoverLink />
                </div>
            },
        };
    }

    html! {
        <>
            {
                match &*response {
                    None => html! { <div>{"Loading..."}</div> },
                    Some(Ok(res)) => {
                        let origin = gloo_utils::window().location().origin().unwrap_or_default();
                        let newevent_url = format!("{}/newevent?customer={}", origin, res.customer);
                        let on_click_copy = {
                            let copied = copied.clone();
                            let url = newevent_url.clone();
                            Callback::from(move |_| {
                                let _ = gloo_utils::window()
                                    .navigator()
                                    .clipboard()
                                    .write_text(&url);
                                copied.set(true);
                            })
                        };
                        html! {
                            <div class="subscribe-success">
                                <div class="title">{"Thank you for subscribing!"}</div>
                                <div class="instructions">
                                    {"Save this URL to create premium events with your subscription:"}
                                </div>
                                <div class="link-box" onclick={on_click_copy}>
                                    <div class="link">{ newevent_url.clone() }</div>
                                    <div class="copy">
                                        { if *copied { "Copied" } else { "Copy" } }
                                    </div>
                                </div>
                                <a href={newevent_url}>
                                    <button class="button-red">{"Open"}</button>
                                </a>
                                if let Some(portal_url) = &res.portal_url {
                                    <a href={portal_url.clone()}>
                                        <button class="button-red">{"Manage Subscription"}</button>
                                    </a>
                                }
                            </div>
                        }
                    },
                    Some(Err(e)) => html! { <div>{format!("Error: {}", e)}</div> },
                }
            }
        </>
    }
}

#[derive(Properties, PartialEq, Eq)]
struct RecoverLinkProps {
    #[prop_or_default]
    email: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoverState {
    Idle,
    Sending,
    Sent,
    Failed,
}

#[function_component]
fn RecoverLink(props: &RecoverLinkProps) -> Html {
    let email = use_state(|| props.email.clone());
    let state = use_state(|| RecoverState::Idle);

    let trimmed = email.trim().to_string();
    let valid = !trimmed.is_empty() && CreateEventValidation::check_email(&trimmed).is_none();

    let oninput = {
        let email = email.clone();
        Callback::from(move |e: InputEvent| {
            let input: HtmlInputElement = e.target_dyn_into().unwrap_throw();
            email.set(input.value());
        })
    };

    let onsubmit = {
        let state = state.clone();
        Callback::from(move |e: SubmitEvent| {
            e.prevent_default();

            let state = state.clone();
            let email = trimmed.clone();
            state.set(RecoverState::Sending);

            spawn_local(async move {
                state.set(match fetch::subscription_recover(BASE_API, email).await {
                    Ok(()) => RecoverState::Sent,
                    Err(e) => {
                        log::error!("recover error: {e}");
                        RecoverState::Failed
                    }
                });
            });
        })
    };

    if *state == RecoverState::Sent {
        return html! {
            <div class="instructions" data-testid="recover-sent">
                {"If you have a subscription, we've sent you a link. Please also check your spam folder. "}
                {"If nothing arrives, please "}
                <a href="mailto:mail@live-ask.com">{"contact us"}</a>
                {" from your subscription email address."}
            </div>
        };
    }

    html! {
        <form {onsubmit}>
            <div class="input-box">
                <input
                    data-testid="recover-email"
                    type="email"
                    name="email"
                    placeholder="subscription email"
                    value={(*email).clone()}
                    maxlength="100"
                    required=true
                    {oninput}
                />
            </div>
            if *state == RecoverState::Failed {
                <div class="instructions">{"Something went wrong, please try again."}</div>
            }
            <button
                data-testid="recover-submit"
                type="submit"
                class="button-red"
                disabled={!valid || *state == RecoverState::Sending}
            >
                {"Email me my link"}
            </button>
        </form>
    }
}
