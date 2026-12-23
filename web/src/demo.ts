// Demo mode with a lock. If "Require a passkey to turn off demo mode" is on, the server keeps this
// device in demo mode until a passkey is used, so handing someone the laptop is safe.
import { api } from "./api"
import { confirmDialog } from "./confirm"
import { isDemo, setDemo } from "./format"

/** Shown on every page when the database was filled by `lumaurel demo-data`. */
export const SAMPLE_TEXT = "Sample data: these accounts and transactions are made up."
export const SAMPLE_HELP = "https://github.com/apatel78/Lumaurel/blob/main/docs/development.md#start-with-your-own-data"

const fromB64 = (s: string) => Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(s.length / 4) * 4, "=")), (c) => c.charCodeAt(0)).buffer
const toB64 = (buf: ArrayBuffer) => {
  let s = ""
  new Uint8Array(buf).forEach((b) => (s += String.fromCharCode(b)))
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")
}

/** Asks for a passkey; the answer is for the server to check. Throws if it was cancelled. */
export async function askForPasskey(): Promise<unknown> {
  if (!window.PublicKeyCredential) throw new Error("This browser doesn't support passkeys")
  const { options } = await api.demoLeaveOptions()
  const o = ((options as { publicKey?: Record<string, unknown> }).publicKey ?? options) as { challenge: string; allowCredentials?: { id: string }[] }
  let credential: PublicKeyCredential
  try {
    credential = (await navigator.credentials.get({
      publicKey: { ...o, challenge: fromB64(o.challenge), allowCredentials: (o.allowCredentials ?? []).map((c) => ({ ...c, id: fromB64(c.id) })) } as PublicKeyCredentialRequestOptions,
    })) as PublicKeyCredential
  } catch (e) {
    throw new Error((e as Error).name === "NotAllowedError" ? "Cancelled or timed out" : "Couldn't use your passkey")
  }
  const r = credential.response as AuthenticatorAssertionResponse
  return {
    id: credential.id,
    rawId: toB64(credential.rawId),
    type: credential.type,
    response: {
      clientDataJSON: toB64(r.clientDataJSON),
      authenticatorData: toB64(r.authenticatorData),
      signature: toB64(r.signature),
      ...(r.userHandle ? { userHandle: toB64(r.userHandle) } : {}),
    },
    extensions: credential.getClientExtensionResults(),
  }
}

async function proveItsYou(): Promise<void> {
  await api.demoLeave(await askForPasskey())
}

/** Before demo mode goes off: confirm, and if it's locked, a passkey. False means stay in demo mode. */
export async function mayLeaveDemo(onError: (message: string) => void): Promise<boolean> {
  let locked = false
  try {
    locked = (await api.demoLock()).locked
  } catch {
    // If we can't tell, ask for the passkey only when the server says so; the server enforces it anyway.
  }
  const text = locked ? "Leave demo mode? You'll be asked for your passkey" : "Leave demo mode and show your real numbers?"
  if (!(await confirmDialog(text, { confirm: locked ? "Use passkey" : "Show them", danger: false }))) return false
  if (!locked) return true
  try {
    await proveItsYou()
    return true
  } catch (e) {
    onError(`${(e as Error).message}. Demo mode is still on`)
    return false
  }
}

/**
 * Before demo mode goes on: the server locks this device in if the setting is on. False means it couldn't
 * be asked, so demo mode doesn't start: it would look locked while anyone could turn it off.
 */
export async function mayStartDemo(onError: (message: string) => void): Promise<boolean> {
  try {
    await api.demoLockStart()
    // Real pages saved for offline use mustn't be what the person you hand this to finds.
    await globalThis.caches?.delete("lumaurel-pages").catch(() => {})
    return true
  } catch {
    onError("Couldn't turn on demo mode, so your real numbers are still showing. Check your connection and try again")
    return false
  }
}

/** The server says this device is locked into demo mode but the screen forgot (cookies cleared): fall back in line. */
export async function syncLockedDemo(): Promise<boolean> {
  try {
    const { locked } = await api.demoLock()
    if (locked && !isDemo()) {
      setDemo(true)
      return true
    }
  } catch {
    // ignore
  }
  return false
}
