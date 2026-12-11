//! Implementation of `#[photon_leptos::subscribe_gate]` and `#[photon_leptos::delivery_gate]`.
//!
//! Both keep the annotated function unchanged (so it can be unit-tested directly) and, under
//! `feature = "ssr"`, add a wrapper with the fn-pointer shape photon-axum expects plus an
//! `inventory::submit!` of the gate descriptor. The wrapper downcasts the opaque `WsActor` to
//! the type of the function's first parameter; a mismatch denies.

use darling::FromMeta;
use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{parse_macro_input, FnArg, ItemFn, Type};

#[derive(Debug, FromMeta)]
struct GateAttrs {
    topic: syn::LitStr,
}

/// Which gate macro is expanding.
#[derive(Clone, Copy)]
pub enum GateKind {
    /// `#[subscribe_gate]`: `(actor, key: Option<&str>)`, once per upgrade.
    Subscribe,
    /// `#[delivery_gate]`: `(actor, event: &Event)`, once per frame per socket.
    Delivery,
}

impl GateKind {
    const fn attr_name(self) -> &'static str {
        match self {
            Self::Subscribe => "subscribe_gate",
            Self::Delivery => "delivery_gate",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Subscribe => "subscribe",
            Self::Delivery => "delivery",
        }
    }
}

/// Expand a gate attribute on an async fn.
pub fn gate_impl(kind: GateKind, attr: TokenStream, item: TokenStream) -> TokenStream {
    let metas = match darling::ast::NestedMeta::parse_meta_list(attr.into()) {
        Ok(v) => v,
        Err(e) => return e.to_compile_error().into(),
    };
    let attrs = match GateAttrs::from_list(&metas) {
        Ok(v) => v,
        Err(e) => return e.write_errors().into(),
    };
    let input_fn = parse_macro_input!(item as ItemFn);
    match expand(kind, &attrs, &input_fn) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

fn expand(
    kind: GateKind,
    attrs: &GateAttrs,
    input_fn: &ItemFn,
) -> syn::Result<proc_macro2::TokenStream> {
    let attr_name = kind.attr_name();
    if input_fn.sig.asyncness.is_none() {
        return Err(syn::Error::new_spanned(
            &input_fn.sig,
            format!("#[photon_leptos::{attr_name}] can only be used on async functions"),
        ));
    }
    if input_fn.sig.inputs.len() != 2 {
        let shape = match kind {
            GateKind::Subscribe => "(actor: &YourActor, key: Option<&str>)",
            GateKind::Delivery => "(actor: &YourActor, event: &photon_leptos::server::Event)",
        };
        return Err(syn::Error::new_spanned(
            &input_fn.sig.inputs,
            format!("#[photon_leptos::{attr_name}] expects {shape} -> bool"),
        ));
    }
    let actor_ty = actor_type(&input_fn.sig.inputs[0])?;

    let fn_name = &input_fn.sig.ident;
    let topic = &attrs.topic;
    let label = kind.label();
    let wrapper = format_ident!("__photon_{}_gate_{}", label, fn_name);
    let actor_ty_name = quote!(#actor_ty).to_string().replace(' ', "");

    let call_with_actor = if type_is_ws_actor(actor_ty) {
        quote! { #fn_name(actor, second).await }
    } else {
        quote! {
            match actor.downcast_ref::<#actor_ty>() {
                ::std::option::Option::Some(actor) => #fn_name(actor, second).await,
                ::std::option::Option::None => {
                    photon_leptos::server::gate_actor_type_mismatch(#topic, #label, #actor_ty_name);
                    false
                }
            }
        }
    };

    let (second_ty, descriptor) = match kind {
        GateKind::Subscribe => (
            quote! { ::std::option::Option<&'a str> },
            quote! { photon_leptos::server::SubscribeGateDescriptor::new(#topic, #wrapper) },
        ),
        GateKind::Delivery => (
            quote! { &'a photon_leptos::server::Event },
            quote! { photon_leptos::server::DeliveryGateDescriptor::new(#topic, #wrapper) },
        ),
    };

    Ok(quote! {
        #input_fn

        #[cfg(feature = "ssr")]
        #[doc(hidden)]
        fn #wrapper<'a>(
            actor: &'a photon_leptos::server::WsActor,
            second: #second_ty,
        ) -> photon_leptos::server::GateFuture<'a> {
            ::std::boxed::Box::pin(async move { #call_with_actor })
        }

        #[cfg(feature = "ssr")]
        photon_leptos::inventory::submit! {
            #descriptor
        }
    })
}

/// `T` from a first parameter typed `&T`.
fn actor_type(arg: &FnArg) -> syn::Result<&Type> {
    let FnArg::Typed(pat_ty) = arg else {
        return Err(syn::Error::new_spanned(
            arg,
            "the first parameter must be the subscriber's actor, typed `&YourActor`",
        ));
    };
    match pat_ty.ty.as_ref() {
        Type::Reference(r) if r.mutability.is_none() => Ok(r.elem.as_ref()),
        other => Err(syn::Error::new_spanned(
            other,
            "the first parameter must be a shared reference to the actor type the host's \
             PhotonUserExtractor::actor stores, e.g. `&SessionActor`",
        )),
    }
}

/// Whether `ty` names `WsActor` itself (passed through without a downcast).
fn type_is_ws_actor(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "WsActor"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use syn::parse_quote;

    fn attrs() -> GateAttrs {
        GateAttrs {
            topic: parse_quote!("notes.changed"),
        }
    }

    #[test]
    fn delivery_gate_downcasts_to_the_first_param_type() {
        let f: ItemFn = parse_quote! {
            async fn can_see(actor: &SessionActor, event: &Event) -> bool { true }
        };
        let out = expand(GateKind::Delivery, &attrs(), &f)
            .unwrap()
            .to_string();
        assert!(out.contains("downcast_ref :: < SessionActor >"), "{out}");
        assert!(out.contains("DeliveryGateDescriptor :: new"), "{out}");
        assert!(out.contains("__photon_delivery_gate_can_see"), "{out}");
    }

    #[test]
    fn ws_actor_param_skips_the_downcast() {
        let f: ItemFn = parse_quote! {
            async fn room(actor: &photon_leptos::server::WsActor, key: Option<&str>) -> bool { true }
        };
        let out = expand(GateKind::Subscribe, &attrs(), &f)
            .unwrap()
            .to_string();
        assert!(!out.contains("downcast_ref"), "{out}");
        assert!(out.contains("SubscribeGateDescriptor :: new"), "{out}");
    }

    #[test]
    fn rejects_sync_fn_wrong_arity_and_owned_actor() {
        let sync: ItemFn = parse_quote! { fn g(a: &A, k: Option<&str>) -> bool { true } };
        assert!(expand(GateKind::Subscribe, &attrs(), &sync).is_err());

        let one: ItemFn = parse_quote! { async fn g(a: &A) -> bool { true } };
        assert!(expand(GateKind::Subscribe, &attrs(), &one).is_err());

        let owned: ItemFn = parse_quote! { async fn g(a: A, k: Option<&str>) -> bool { true } };
        let err = expand(GateKind::Subscribe, &attrs(), &owned).unwrap_err();
        assert!(err.to_string().contains("shared reference"), "{err}");
    }
}
