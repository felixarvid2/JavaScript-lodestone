//! `Trace`, `Finalize` and `JsData` with Boa's attributes.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, parse_macro_input, parse_quote};

/// `#[boa_gc(unsafe_empty_trace)]` and `#[boa_gc(empty_trace)]`.
fn is_empty_trace(input: &DeriveInput) -> bool {
    input.attrs.iter().any(|attr| {
        let mut empty = false;
        if attr.path().is_ident("boa_gc") {
            let _ = attr.parse_nested_meta(|meta| {
                empty |=
                    meta.path.is_ident("unsafe_empty_trace") || meta.path.is_ident("empty_trace");
                Ok(())
            });
        }
        empty
    })
}

/// A pattern for every field of `fields` and the traced ones among them.
fn bindings(path: Tokens, fields: &Fields) -> (Tokens, Vec<syn::Ident>) {
    let mut traced = Vec::new();
    let names: Vec<_> = fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            if field
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("unsafe_ignore_trace"))
            {
                return None;
            }
            let name = format_ident!("field_{index}");
            traced.push(name.clone());
            Some(name)
        })
        .collect();
    let pattern = match fields {
        Fields::Unit => quote!(#path),
        Fields::Unnamed(_) => {
            let names = names.iter().map(|name| match name {
                Some(name) => quote!(#name),
                None => quote!(_),
            });
            quote!(#path(#(#names),*))
        }
        Fields::Named(fields) => {
            let names = fields.named.iter().zip(&names).filter_map(|(field, name)| {
                let field = field.ident.as_ref()?;
                name.as_ref().map(|name| quote!(#field: #name,))
            });
            quote!(#path { #(#names)* .. })
        }
    };
    (pattern, traced)
}

#[proc_macro_derive(Trace, attributes(boa_gc, unsafe_ignore_trace))]
pub fn derive_trace(input: TokenStream) -> TokenStream {
    let mut input = parse_macro_input!(input as DeriveInput);
    let name = input.ident.clone();
    let mut arms: Vec<(Tokens, Vec<syn::Ident>)> = Vec::new();
    if !is_empty_trace(&input) {
        match &input.data {
            Data::Struct(data) => arms.push(bindings(quote!(Self), &data.fields)),
            Data::Enum(data) => {
                for variant in &data.variants {
                    let ident = &variant.ident;
                    arms.push(bindings(quote!(Self::#ident), &variant.fields));
                }
            }
            Data::Union(_) => {
                return syn::Error::new_spanned(&name, "a union cannot be traced")
                    .to_compile_error()
                    .into();
            }
        }
        for parameter in input.generics.type_params_mut() {
            parameter.bounds.push(parse_quote!(::boa_gc::Trace));
        }
    }
    arms.retain(|(_, traced)| !traced.is_empty());
    let trace = arms.iter().map(
        |(pattern, traced)| quote!(#pattern => { #(::boa_gc::Trace::trace(#traced, tracer);)* }),
    );
    let finalize = arms.iter().map(
        |(pattern, traced)| quote!(#pattern => { #(::boa_gc::Trace::run_finalizer(#traced);)* }),
    );
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        #[automatically_derived]
        impl #impl_generics ::boa_gc::Trace for #name #type_generics #where_clause {
            #[allow(unused_variables, unreachable_patterns, clippy::all)]
            fn trace(&self, tracer: &mut ::boa_gc::Tracer<'_, '_>) {
                match self {
                    #(#trace)*
                    _ => {}
                }
            }

            #[allow(unreachable_patterns, clippy::all)]
            fn run_finalizer(&self) {
                ::boa_gc::Finalize::finalize(self);
                match self {
                    #(#finalize)*
                    _ => {}
                }
            }
        }
    }
    .into()
}

#[proc_macro_derive(Finalize, attributes(boa_gc, unsafe_ignore_trace))]
pub fn derive_finalize(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        #[automatically_derived]
        impl #impl_generics ::boa_gc::Finalize for #name #type_generics #where_clause {}
    }
    .into()
}

#[proc_macro_derive(JsData, attributes(boa_gc, boa, unsafe_ignore_trace))]
pub fn derive_js_data(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let (impl_generics, type_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        #[automatically_derived]
        impl #impl_generics ::boa_engine::JsData for #name #type_generics #where_clause {}
    }
    .into()
}
