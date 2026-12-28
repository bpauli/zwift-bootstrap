# Update protocol

This document describes the files that `zwift-bootstrap` reads from the Zwift CDN. All facts come from public HTTP responses. No request needs a login.

## Base URL

```text
https://cdn.zwift.com/gameassets/Zwift_Updates_Root/
```

## Version file

`GET {base}Zwift_ver_cur.xml` returns one empty XML element:

```xml
<Zwift version="1.0.167050" sversion="1.123.0 (167050)" gbranch="..." gcommit="..." GAME_URL="https://us-or-rly101.zwift.com" manifest="Zwift_1.0.167050_ce7420cb_manifest.xml" manifest_checksum="667523848" ver_cur_checksum="1134193414"/>
```

| Attribute | Use |
| --- | --- |
| `version` | Game version, `major.minor.build`. |
| `manifest` | File name of the manifest, relative to the base URL. |
| `manifest_checksum` | CRC-32 of the manifest file. `-1` means "not provided". |
| `mandatory_version` | Optional. Printed by `check`. |

The tool ignores the other attributes.

## Manifest

`GET {base}{manifest}` returns the list of game files. The response can come with `Content-Encoding: gzip`.

```xml
<Zwift version="1.0.167050" folder="Zwift_1.0.167050_ce7420cb">
    <files>
        <file>
            <path>data\Worlds\world9\map04.ztx</path>
            <length>60</length>
            <modified>2026-10-01 17:32:38.235</modified>
            <checksum>351459945</checksum>
        </file>
    </files>
</Zwift>
```

| Item | Use |
| --- | --- |
| `folder` | Server folder that holds the files of this version. |
| `path` | Path relative to the install directory, with `\` separators. |
| `length` | File size in bytes. |
| `modified` | File time stamp. The tool treats it as UTC and sets the file time from it. |
| `checksum` | CRC-32 of the file. `-1` means "not provided". |

A current manifest lists about 19800 files and 4.8 GiB.

## Game files

`GET {base}{folder}/{path}` with each `\` in `path` changed to `/`. The server sends the raw file bytes. A path that keeps `\` as `%5C` gets HTTP 403.

## Checksums

All checksums are standard CRC-32 (IEEE, the zlib `crc32`), written as a signed 32-bit decimal. To check one by hand:

```sh
python3 -c 'import sys,zlib; v=zlib.crc32(open(sys.argv[1],"rb").read()); print(v-(1<<32) if v>=1<<31 else v)' FILE
```

## Install directory

Game files go straight into the install directory at their manifest paths. The tool also keeps a copy of the manifest and of `Zwift_ver_cur.xml` there, and its own state in `.zwift-bootstrap/`.

## Game start

`launch` runs this command in the install directory:

```text
wine .zwift-bootstrap/ZwiftLauncher.exe ZwiftApp.exe --launcher_version=1.2.0
```

When `launch` has a token (see "Login"), it puts the token in the environment variable `ZWIFT_BOOTSTRAP_TOKEN`. The stub appends ` --token=<value>` to the command line of the game without a change, and removes the variable before it starts the game. The game reads `--token=` from its raw Windows command line and does not remove the `\"` escapes that Wine adds when it converts a Unix argument. So the token cannot go to the game as a Unix argument. When `launch` has no token, it removes `ZWIFT_BOOTSTRAP_TOKEN` from the environment, and the stub adds no `--token=`.

Before the start, `launch` prepares the game for video routes:

- It switches off Video Screenshots. For each `drive_c/users/<name>/Documents/Zwift/prefs.xml` in the prefix (not `Public`), it sets `ZWIFT/CONFIG/VIDEO_CAPTURE_ENABLED` to `0`, or adds the element when it is missing. A missing element means on in the game. `launch` changes only the bytes of this element and writes the file only when the value is not `0`. The game reads `prefs.xml` at start. It writes all of it again while it starts and at exit, with the values that it read, so the `0` stays (measured on game 1.126.0). `launch` does not make the file, and it does not write a file that is not a complete `ZWIFT/CONFIG` document.
- It runs `wine --version`. From Wine 11.20, dxgi refuses `D3D11_CREATE_DEVICE_VIDEO_SUPPORT` on an adapter with no decode profiles, and the OpenGL adapter of the default renderer has none. The video check of the game then logs `VideoDecoderContext: ... device creation failed (0x887A0004)`. So on Wine 11.20 and later, `launch` sets `WINE_D3D_CONFIG=renderer=vulkan`, and keeps the other keys of the caller. It does this only when each `prefs.xml` has Video Screenshots off, because with the Vulkan renderer the video capture can stop the game at the start of a ride. A `WINE_D3D_CONFIG` of the caller that has a `renderer` key stays as it is. `WINE_D3D_CONFIG` has priority over the registry keys `AppDefaults\ZwiftApp.exe\Direct3D` and `Direct3D`.

`ZwiftLauncher.exe` is a small stub from `shim/zwiftlauncher.c`. It starts the rest of its command line as a child process and waits for it. The game needs a parent process with this name. At start, game 1.124.0 finds the parent of each `zwiftapp.exe` process and reads the image path of that parent. If the path does not contain `ZwiftLauncher.exe`, `ZwiftHelper.exe` or `devenv.exe`, the game runs `ZwiftLauncher.exe` and exits. When that start fails, the game shows "Could not run Update process. Zwift may not be up to date." with the title `ERROR ZA1`, and continues after the user clicks OK. A process named `ZwiftAppDev.exe` skips this check. The stub puts the game in a Windows Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. When `launch` stops, for example on Ctrl+C or `SIGTERM`, the job closes and stops the game and its children. Other Wine processes in the prefix keep running.

Without `--token=`, the game goes `ZSF_UNINITIALIZED -> ZSF_LOGIN` and shows its own login screen. Do not pass an empty `--token=` value. With an empty value, game 1.124.0 goes to `ZSF_TOKEN_LOGIN`, logs `ZwiftLogin: Logging in with username ** and custom OAuth client 'Game_Launcher'` and `[27] Could not acquire access token because credentials are missing`, and shows "Oops. Wrong email/password" before the user types anything. So `launch` never sets an empty `ZWIFT_BOOTSTRAP_TOKEN`.

With `--token=<JSON>`, the game always uses the OAuth client `Game_Launcher`. It sets the expiry of the access token to 0 and refreshes the token at once with this client. So the token must come from `Game_Launcher`. A token of another client fails with "Token client and authorized client don't match".

## Login

The Zwift login server is Keycloak, realm `https://secure.zwift.com/auth/realms/zwift/`. zwift-bootstrap logs in like the official launcher: public client `Game_Launcher`, no client secret, no PKCE, no `state`. Keycloak accepts only `http://zwift/` as the redirect URI of this client. All requests below go to `<realm>protocol/openid-connect/`.

1. The login window `zwift-bootstrap-login` (WebKitGTK) opens `auth?client_id=Game_Launcher&redirect_uri=http%3A%2F%2Fzwift%2F&login=true&response_type=code`. The login page loads Google reCAPTCHA, so a login without a browser engine is not possible.
2. After the login, Keycloak redirects to `http://zwift/?session_state=...&iss=...&code=...`. The window catches this navigation before it loads, writes the URL on stdout and closes. If the navigation gets through, the load fails, because the host `zwift` does not resolve, and the window catches the URL there. A redirect with `error=` in place of `code=` gives no token.
3. `zwift-bootstrap` sends `POST token` with the form fields `grant_type=authorization_code`, `client_id=Game_Launcher`, `code` and `redirect_uri=http://zwift/`.
4. The answer is a JSON token response with `access_token` (21600 s) and `refresh_token` (691200 s, 8 days). The game gets this body without a change as `--token=`. zwift-bootstrap keeps only the `refresh_token`, in `$XDG_STATE_HOME/zwift-bootstrap/session.json` as `{"refresh_token":"..."}`, mode 0600.
5. At the next start, `POST token` with `grant_type=refresh_token`, `client_id=Game_Launcher` and `refresh_token` gives a new token response. The logout of the game at exit does not end this session, and Zwift does not rotate refresh tokens.

The official launcher keeps the Keycloak cookie in a WebView2 profile, so a second login page redirects at once. The login window of zwift-bootstrap keeps no cookie. The kept refresh token belongs to the same session as that cookie, so the cookie would give nothing more, and `logout` has only one file to delete.

The decisions of `launch`:

- The server refuses the refresh token (HTTP 400 or 401): `launch` deletes the session file and opens the login window.
- The server does not answer, or answers with another status: the session file stays, no window opens, and the game shows its login screen. The login page cannot load either.
- Each other problem (no display, no WebKitGTK, a closed window, a refused code) also gives the game login screen.

`logout` sends `POST logout` with `client_id=Game_Launcher` and `refresh_token`. Keycloak answers 204. Then `logout` deletes the session file. When the server does not answer, the file stays, so that a second `logout` can end the session.
