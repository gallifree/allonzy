//! Calls from and to Java, see `Native.kt` and `Platform.kt`.

use crate::{access, service};
use android_activity::AndroidAppWaker;
use jni::{
    Env, EnvUnowned, JavaVM,
    errors::{LogErrorAndDefault, Result},
    jni_sig, jni_str,
    objects::{JClass, JObject, JString, JValue},
    refs::Global,
    sys::jint,
};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

static PLATFORM: Mutex<Option<Arc<Global<JObject<'static>>>>> = Mutex::new(None);
static WAKER: Mutex<Option<AndroidAppWaker>> = Mutex::new(None);
/// space of the system bars and the on-screen keyboard: left, top, right, bottom
static INSETS: Mutex<[i32; 4]> = Mutex::new([0; 4]);

pub fn set_waker(waker: AndroidAppWaker) {
    *WAKER.lock().expect("lock") = Some(waker);
}

/// Makes the frontend draw again.
pub fn wake() {
    if let Some(waker) = &*WAKER.lock().expect("lock") {
        waker.wake();
    }
}

pub fn insets() -> [i32; 4] {
    *INSETS.lock().expect("lock")
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_mu_gallifree_allonzy_Native_init<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    platform: JObject<'l>,
    files: JString<'l>,
    libs: JString<'l>,
) {
    env.with_env(|env| -> Result<()> {
        *PLATFORM.lock().expect("lock") = Some(Arc::new(env.new_global_ref(&platform)?));
        let files = PathBuf::from(files.try_to_string(env)?);
        service::init(&files);
        access::init(&files, &PathBuf::from(libs.try_to_string(env)?));
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_mu_gallifree_allonzy_Native_startService<'l>(
    _: EnvUnowned<'l>,
    _: JClass<'l>,
) {
    service::start();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_mu_gallifree_allonzy_Native_insets<'l>(
    _: EnvUnowned<'l>,
    _: JClass<'l>,
    left: jint,
    top: jint,
    right: jint,
    bottom: jint,
) {
    *INSETS.lock().expect("lock") = [left, top, right, bottom];
    wake();
}

/// Shows a message to the user.
#[unsafe(no_mangle)]
pub extern "system" fn Java_mu_gallifree_allonzy_Native_message<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    message: JString<'l>,
) {
    env.with_env(|env| -> Result<()> {
        access::set_message(message.try_to_string(env)?);
        wake();
        Ok(())
    })
    .resolve::<LogErrorAndDefault>()
}

/// Returns an error message, or an empty string.
#[unsafe(no_mangle)]
pub extern "system" fn Java_mu_gallifree_allonzy_Native_pair<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    port: jint,
    code: JString<'l>,
) -> JString<'l> {
    env.with_env(|env| -> Result<JString<'l>> {
        let code = code.try_to_string(env)?;
        let result = access::pair(port as u16, &code);
        env.new_string(result.err().unwrap_or_default())
    })
    .resolve::<LogErrorAndDefault>()
}

/// Returns an error message, or an empty string.
#[unsafe(no_mangle)]
pub extern "system" fn Java_mu_gallifree_allonzy_Native_startHelper<'l>(
    mut env: EnvUnowned<'l>,
    _: JClass<'l>,
    port: jint,
) -> JString<'l> {
    env.with_env(|env| -> Result<JString<'l>> {
        let result = access::start(port as u16);
        env.new_string(result.err().unwrap_or_default())
    })
    .resolve::<LogErrorAndDefault>()
}

pub fn set_up_access() {
    call(|env, platform| {
        env.call_method(platform, jni_str!("setUpAccess"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

pub fn start_access() {
    call(|env, platform| {
        env.call_method(platform, jni_str!("startAccess"), jni_sig!("()V"), &[])?;
        Ok(())
    });
}

pub fn copy(text: &str) {
    call(|env, platform| {
        let text = env.new_string(text)?;
        let args = [JValue::Object(&text)];
        let sig = jni_sig!("(Ljava/lang/String;)V");
        env.call_method(platform, jni_str!("copy"), sig, &args)?;
        Ok(())
    });
}

fn call(f: impl FnOnce(&mut Env<'_>, &JObject<'static>) -> Result<()>) {
    let Some(platform) = PLATFORM.lock().expect("lock").clone() else {
        return;
    };
    let result =
        JavaVM::singleton().and_then(|vm| vm.attach_current_thread(|env| f(env, &platform)));
    if let Err(e) = result {
        log::error!("call to Java failed: {e}");
    }
}
