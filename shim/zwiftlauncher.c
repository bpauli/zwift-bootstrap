/* ZwiftLauncher.exe for Wine: "ZwiftLauncher.exe GAME.exe ARGS..." starts
 * "GAME.exe ARGS..." as a child and waits for it.
 *
 * At start, ZwiftApp.exe reads the image path of its parent process. If the
 * path does not contain "ZwiftLauncher.exe", "ZwiftHelper.exe" or "devenv.exe",
 * the game starts "ZwiftLauncher.exe" and exits, or shows "Could not run Update
 * process" (ERROR ZA1) when that fails. A parent with this name passes the
 * check. See docs/protocol.md.
 *
 * Wine leaves the current directory out of the CreateProcessW search path
 * here, so the game is found with SearchPathW first.
 *
 * The game reads --token=JSON from its raw command line and does not undo
 * the \" escapes that Wine adds when it converts a Unix argv. So the JSON
 * comes in ZWIFT_BOOTSTRAP_TOKEN and is appended unescaped. */
#include <windows.h>

#define TOKEN_ENV L"ZWIFT_BOOTSTRAP_TOKEN"
#define TOKEN_ARG L" --token="

static WCHAR *skip_arg(WCHAR *p)
{
    if (*p == L'"') {
        for (p++; *p && *p != L'"'; p++) {}
        if (*p) p++;
    } else {
        while (*p && *p != L' ' && *p != L'\t') p++;
    }
    return p;
}

static WCHAR *skip_blanks(WCHAR *p)
{
    while (*p == L' ' || *p == L'\t') p++;
    return p;
}

int main(void)
{
    WCHAR *command = skip_blanks(skip_arg(GetCommandLineW()));
    WCHAR *name = command, *end = skip_arg(command);
    WCHAR buf[MAX_PATH], exe[MAX_PATH];
    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    HANDLE job;
    DWORD code = 1, token = GetEnvironmentVariableW(TOKEN_ENV, NULL, 0);
    if (*name == L'"') name++, end--;
    if (end <= name || end - name >= MAX_PATH) return 2;
    lstrcpynW(buf, name, (int)(end - name) + 1);
    if (token) {
        int len = lstrlenW(command), arg = lstrlenW(TOKEN_ARG);
        WCHAR *line = HeapAlloc(GetProcessHeap(), 0, (len + arg + token) * sizeof(WCHAR));
        if (!line) return 5;
        lstrcpyW(line, command);
        lstrcpyW(line + len, TOKEN_ARG);
        GetEnvironmentVariableW(TOKEN_ENV, line + len + arg, token);
        SetEnvironmentVariableW(TOKEN_ENV, NULL);
        command = line;
    }
    ZeroMemory(&si, sizeof si);
    si.cb = sizeof si;
    if (!SearchPathW(NULL, buf, NULL, MAX_PATH, exe, NULL)) return 3;
    job = CreateJobObjectW(NULL, NULL);
    if (job) {
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION limit;
        ZeroMemory(&limit, sizeof limit);
        limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limit, sizeof limit)) {
            CloseHandle(job);
            job = NULL;
        }
    }
    if (!CreateProcessW(exe, command, NULL, NULL, FALSE, CREATE_SUSPENDED, NULL, NULL, &si, &pi)) {
        if (job) CloseHandle(job);
        return 4;
    }
    if (job && !AssignProcessToJobObject(job, pi.hProcess)) {
        CloseHandle(job);
        job = NULL;
    }
    ResumeThread(pi.hThread);
    CloseHandle(pi.hThread);
    WaitForSingleObject(pi.hProcess, INFINITE);
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    if (job) CloseHandle(job);
    return (int)code;
}
