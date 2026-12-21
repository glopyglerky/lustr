//! A fresh native check consumes the original host macro's returned tokens.
use super::*;
use serde_json::{Value, json};
use std::{io::Write, path::PathBuf, process::{Command, Stdio}, sync::Arc};

struct SelectedMacro {
    server: PathBuf,
    dylib: PathBuf,
}

impl ProceduralMacros for SelectedMacro {
    fn expand(&self, call: &Call, ctx: &ExpandCtx<'_>, strings: &mut Vec<String>)
        -> Option<Result<ProceduralExpansion, Diag>>
    {
        let [krate, name] = call.segs.as_slice() else { return None; };
        if krate.text != "probe_macro" || name.text != "add_one" {
            return None;
        }
        Some(self.expand_selected(call, ctx, strings)
            .map(|tokens| ProceduralExpansion { tokens, environment: Vec::new(), paths: Vec::new() })
            .map_err(|error| Diag::new(C_UNSUPPORTED, call.span, error, "")))
    }
}

impl SelectedMacro {
    fn expand_selected(&self, call: &Call, ctx: &ExpandCtx<'_>, strings: &[String])
        -> Result<Vec<Tt>, String>
    {
        let [Tt::Tok(argument)] = call.inner.as_slice() else {
            return Err("the macro fixture takes one integer token".into());
        };
        if !matches!(argument.tok, Tok::Int(_, None, _)) {
            return Err("the macro fixture takes one unsuffixed integer token".into());
        }

        // Original Rust Analyzer's legacy JSON v6 uses opaque span IDs. The
        // test maps the observed call-site and input-token IDs back to their
        // actual native source ranges; any other returned span is unrepresented.
        let argument_text = tok_text(&argument.tok, strings, ctx.interner);
        let requests = [
            json!({"ApiVersionCheck": {}}),
            json!({"ListMacros": {"dylib_path": self.dylib}}),
            json!({"ExpandMacro": {
                "lib": self.dylib, "env": [], "current_dir": ctx.real_path.parent(),
                "macro_name": "add_one", "attributes": null,
                "macro_body": {
                    "subtree": [2, 2, 0, 0, 1], "literal": [4, 0, 3, u32::MAX],
                    "punct": [], "ident": [], "token_tree": [1], "text": [argument_text],
                },
                "has_global_spans": {"def_site": 1, "call_site": 2, "mixed_site": 3},
            }}),
        ];
        let mut child = Command::new(&self.server).args(["--format", "json-legacy"])
            .env("RUST_ANALYZER_INTERNALS_DO_NOT_USE", "1")
            .env_remove("LD_LIBRARY_PATH")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|error| error.to_string())?;
        let mut input = child.stdin.take().unwrap();
        let sent = (|| -> std::io::Result<()> {
            for request in requests {
                writeln!(input, "{request}")?;
            }
            Ok(())
        })();
        drop(input);
        let output = child.wait_with_output().map_err(|error| error.to_string())?;
        sent.map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        let responses = serde_json::Deserializer::from_slice(&output.stdout).into_iter::<Value>()
            .collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
        let [version, macros, expansion] = responses.as_slice() else {
            return Err("unexpected macro server responses".into());
        };
        if version["ApiVersionCheck"] != 6 || macros["ListMacros"]["Ok"][0][0] != "add_one" {
            return Err("the pinned macro server did not load this procedural macro".into());
        }

        let tree = &expansion["ExpandMacro"]["Ok"];
        let subtree = tree["subtree"].as_array().ok_or("missing expansion subtree")?;
        let tags = tree["token_tree"].as_array().ok_or("missing expansion tokens")?;
        let literals = tree["literal"].as_array().ok_or("missing expansion literals")?;
        let punctuation = tree["punct"].as_array().ok_or("missing expansion punctuation")?;
        if subtree.len() != 5 || subtree[2] != 0 || subtree[3] != 0
            || subtree[4] != tags.len() || tree["ident"] != json!([])
        {
            return Err("the macro fixture returned an unrepresented token tree".into());
        }
        let span = |id: &Value| match id.as_u64() {
            Some(2) => Ok(call.span),
            Some(4) => Ok(argument.span),
            _ => Err("the macro fixture returned an unrepresented span"),
        };
        tags.iter().map(|tag| {
            let tag = tag.as_u64().ok_or("invalid expansion token tag")? as usize;
            let row = tag >> 2;
            let (tok, span) = match tag & 3 {
                1 => {
                    let [id, text, kind, suffix] = literals.get(row * 4..row * 4 + 4)
                        .ok_or("invalid expansion literal")? else { unreachable!() };
                    if *kind != 3 || *suffix != u32::MAX {
                        return Err("unrepresented expansion literal".into());
                    }
                    let text = tree["text"].get(text.as_u64().ok_or("invalid literal text")? as usize)
                        .and_then(Value::as_str).ok_or("missing literal text")?;
                    let span = span(id)?;
                    let lexed = crate::lexer::lex(text, span.file, span.lo, ctx.interner)
                        .map_err(|error| format!("{error:?}"))?;
                    let [token, end] = lexed.tokens.as_slice() else {
                        return Err("the macro literal did not lex as one token".into());
                    };
                    if !matches!(token.tok, Tok::Int(_, None, None)) || end.tok != Tok::Eof {
                        return Err("unrepresented native macro literal".into());
                    }
                    (token.tok, span)
                }
                2 => {
                    let [id, ch, spacing] = punctuation.get(row * 3..row * 3 + 3)
                        .ok_or("invalid expansion punctuation")? else { unreachable!() };
                    if *ch != u32::from('+') || *spacing != 0 {
                        return Err("unrepresented expansion punctuation".into());
                    }
                    (Tok::Plus, span(id)?)
                }
                _ => return Err("unrepresented expansion token".into()),
            };
            Ok(Tt::Tok(Token { tok, span }))
        }).collect()
    }
}

#[test]
#[ignore = "requires an exact Rust SDK proc-macro server and the host procedural macro fixture"]
fn native_check_consumes_host_expansion() {
    let provider = SelectedMacro {
        server: PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_SERVER").unwrap()),
        dylib: PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_DYLIB").unwrap()),
    };
    let fixture = PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_SOURCE").unwrap());
    let source = std::fs::read_to_string(&fixture).unwrap();
    let interner = Arc::new(Interner::default());
    let known = Arc::new(Known::new(&interner));
    let lexed = crate::lexer::lex(&source, crate::diag::FileId(0), 0, &interner).unwrap();
    let mut context = ExpandCtx::for_file(&interner, &known, &fixture, &source, false);
    context.procedural_macros = Some(&provider);
    context.extern_crates.push(interner.intern("probe_macro"));
    let expanded = expand_lexed(lexed, &context).unwrap();
    let original_argument = source.find("41").unwrap() as u32;
    let generated_call = source.find("probe_macro::add_one").unwrap() as u32;
    assert!(expanded.tokens.windows(3).any(|tokens| {
        matches!(tokens[0].tok, Tok::Int(41, None, _)) && tokens[0].span.lo == original_argument
            && tokens[1].tok == Tok::Plus && tokens[1].span.lo == generated_call
            && matches!(tokens[2].tok, Tok::Int(1, None, _)) && tokens[2].span.lo == generated_call
    }));
    let ast = crate::parser::parse(&expanded, &interner, &known).unwrap();
    let ids = crate::def::CrateIds {
        local: crate::def::LOCAL_CRATE,
        stable: crate::def::synthetic_crate_hash(fixture.to_str().unwrap(), false),
    };
    let program = crate::check::collect::collect(Arc::new(ast), interner, known, ids).unwrap();
    for function in 0..program.fns.len() {
        let (_, diagnostics) = crate::check::check_fn(&program, crate::def::LocalDefId(function as u32));
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
}

struct ImportedMacro {
    selected: Arc<dyn ProceduralMacros>,
    artifact: PathBuf,
    contents: Arc<[u8]>,
    emission: std::cell::Cell<Option<MacroEmission>>,
}

struct MacroEmission;

impl crate::driver::imports::Emission for MacroEmission {
    fn emit(self: Box<Self>) -> Result<Vec<Arc<[u8]>>, String> {
        // A host proc-macro library executes during expansion. It contributes
        // no object to the consumer's linked executable.
        Ok(Vec::new())
    }
}

impl crate::driver::imports::Definitions for ImportedMacro {
    fn mount(&self, _: &mut crate::resolve::imports::ResolvedTables, _: &Interner) -> Result<(), Diag> {
        Ok(())
    }

    fn install(&self, _: &mut crate::check::collect::Program) -> Result<(), Vec<Diag>> {
        Ok(())
    }

    fn validate_checked(&self, _: &crate::check::collect::Program) -> Result<(), String> {
        Ok(())
    }

    fn dependencies(&self) -> Vec<crate::driver::imports::Dependency> {
        vec![crate::driver::imports::Dependency {
            identity: self.artifact.to_str().unwrap().to_owned(),
            contents: self.contents.clone(),
        }]
    }

    fn procedural_macros(&self) -> Option<Arc<dyn ProceduralMacros>> {
        Some(self.selected.clone())
    }

    fn take_emission(&self) -> Result<Box<dyn crate::driver::imports::Emission + 'static>, String> {
        self.emission.take().map(|plan| Box::new(plan) as Box<_>)
            .ok_or_else(|| "macro host input ownership was already transferred".into())
    }
}

#[test]
#[ignore = "requires the pinned host macro server, provider and a native link toolchain"]
fn native_driver_links_host_expansion() {
    let selected = SelectedMacro {
        server: PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_SERVER").unwrap()),
        dylib: PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_DYLIB").unwrap()),
    };
    let artifact = selected.dylib.clone();
    run_native_expansion(Arc::new(selected), artifact);
}

fn run_native_expansion(selected: Arc<dyn ProceduralMacros>, artifact: PathBuf) {
    use crate::driver::{self, Cmd, Preparation, Request, Session, SessionKey};
    let provider = ImportedMacro {
        contents: std::fs::read(&artifact).unwrap().into(),
        selected,
        artifact,
        emission: std::cell::Cell::new(Some(MacroEmission)),
    };
    let fixture = PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_SOURCE").unwrap());
    let output_dir = PathBuf::from(std::env::var_os("LUSTR_TEST_PROC_MACRO_EXECUTION").unwrap());
    std::fs::create_dir(&output_dir).unwrap();
    let output = output_dir.join("consumer.native");
    let mut key = SessionKey::synthetic(&fixture, false);
    key.profile.panic_abort = true;
    let mut session = Session::new(output_dir.join("native-state"), false, key.clone());
    let request = Request {
        cmd: Cmd::Build,
        session: key,
        file: fixture.clone(),
        out: output.clone(),
        json: false,
        timings: false,
        debug: false,
        emit_c: None,
        max_errors: 0,
        run_args: None,
        harness: false,
        cc: false,
        library_options: Default::default(),
        client: Default::default(),
    };
    let prepared = match driver::prepare_imported(&request, &mut session, &provider).unwrap() {
        Preparation::Ready(prepared) => prepared,
        Preparation::Complete(response) | Preparation::Rejected(response)
            | Preparation::Failed(response) | Preparation::IntegrationIncomplete(response) => {
            panic!("cannot prepare native consumer: {} {}", response.code, response.stderr);
        }
    };
    assert!(!prepared.checked_functions().is_empty());
    assert_eq!(prepared.source(), std::fs::read_to_string(&fixture).unwrap());
    assert_eq!(prepared.imported_dependencies()[0].contents, provider.contents);
    let result = prepared.emit();
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(std::fs::read(&output).unwrap().starts_with(b"\x7fELF"));
    let executed = Command::new(&output).output().unwrap();
    assert!(executed.status.success(), "{}", String::from_utf8_lossy(&executed.stderr));
    assert_eq!(std::fs::read(&provider.artifact).unwrap().as_slice(), provider.contents.as_ref());
}

struct SourceReadingMacro {
    client: PathBuf,
    server: PathBuf,
    dylib: PathBuf,
    provider_source: String,
}

impl ProceduralMacros for SourceReadingMacro {
    fn expand(&self, call: &Call, ctx: &ExpandCtx<'_>, strings: &mut Vec<String>)
        -> Option<Result<ProceduralExpansion, Diag>>
    {
        let [krate, name] = call.segs.as_slice() else { return None; };
        if krate.text != "probe_macro" || name.text != "source_value" {
            return None;
        }
        Some(self.expand_in_snapshot(call, ctx, strings)
            .map(|tokens| ProceduralExpansion { tokens, environment: Vec::new(), paths: Vec::new() })
            .map_err(|error| Diag::new(C_UNSUPPORTED, call.span, error.to_string(), "")))
    }
}

impl SourceReadingMacro {
    fn expand_in_snapshot(&self, call: &Call, ctx: &ExpandCtx<'_>, strings: &mut Vec<String>)
        -> Result<Vec<Tt>, Box<dyn std::error::Error>>
    {
        if call.span.ctxt != CtxtId::ROOT {
            return Err("the fixture requires a direct source call".into());
        }
        let [Tt::Tok(argument)] = call.inner.as_slice() else {
            return Err("the fixture requires one native token".into());
        };
        if !matches!(argument.tok, Tok::Int(_, None, _))
            || argument.span.ctxt != CtxtId::ROOT || argument.span.file != call.span.file
        {
            return Err("the fixture requires a source integer".into());
        }
        let name = call.name_text();
        let definition = self.provider_source.find(name).ok_or("missing fixture definition")?;
        let request = json!({
            "server": self.server, "dylib": self.dylib, "macro_name": name,
            "working_directory": std::env::current_dir()?,
            "definition": {"start": definition, "end": definition + name.len()},
            "provider_source": self.provider_source,
            "consumer_source": ctx.src,
            "call": {"start": call.span.lo, "end": call.span.hi},
            "tokens": [{
                "text": tok_text(&argument.tok, strings, ctx.interner),
                "range": {"start": argument.span.lo, "end": argument.span.hi},
            }],
        });
        let mut child = Command::new(&self.client)
            .env("RUST_ANALYZER_USE_POSTCARD", "1")
            .env_remove("LD_LIBRARY_PATH")
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn()?;
        let sent = serde_json::to_writer(child.stdin.take().unwrap(), &request);
        let output = child.wait_with_output()?;
        sent?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
        }
        let tokens: Vec<Value> = serde_json::from_slice(&output.stdout)?;
        let [token] = tokens.as_slice() else {
            return Err("the fixture expects one returned token".into());
        };
        let text = token["text"].as_str().ok_or("missing returned token text")?;
        let offset = |field| -> Result<u32, Box<dyn std::error::Error>> {
            Ok(token["range"][field].as_u64().ok_or("invalid returned offset")?.try_into()?)
        };
        let lo = offset("start")?;
        let hi = offset("end")?;
        if lo > hi || lo < call.span.lo || hi > call.span.hi {
            return Err("returned token span is outside the call".into());
        }
        let lexed = crate::lexer::lex(text, call.span.file, 0, ctx.interner)
            .map_err(|error| format!("{error:?}"))?;
        let [token, end] = lexed.tokens.as_slice() else {
            return Err("returned spelling did not lex as one token".into());
        };
        let Tok::Int(value, None, spelling) = token.tok else {
            return Err("returned token is not an unsuffixed integer".into());
        };
        if end.tok != Tok::Eof {
            return Err("returned token has trailing content".into());
        }
        let spelling = spelling.map(|index| {
            let slot = strings.len() as u32;
            strings.push(lexed.strings[index as usize].clone());
            slot
        });
        let span = Span::new(call.span.file, lo, hi);
        Ok(vec![Tt::Tok(Token { tok: Tok::Int(value, None, spelling), span })])
    }
}

#[test]
#[ignore = "requires the pinned bidirectional macro client, server, and provider"]
fn native_driver_expands_source_reading_macro() {
    let env_path = |name| PathBuf::from(std::env::var_os(name).unwrap());
    let dylib = env_path("LUSTR_TEST_PROC_MACRO_DYLIB");
    let selected = SourceReadingMacro {
        client: env_path("LUSTR_TEST_PROC_MACRO_CLIENT"),
        server: env_path("LUSTR_TEST_PROC_MACRO_SERVER"),
        dylib: dylib.clone(),
        provider_source: std::fs::read_to_string(env_path("LUSTR_TEST_PROC_MACRO_PROVIDER")).unwrap(),
    };
    run_native_expansion(Arc::new(selected), dylib);
}
