// Linux-only native window acceptance, isolated from the user's desktop/data.
// Ordinary unit tests remain headless. Coverage explicitly includes this run.
import { spawn, spawnSync } from "node:child_process";
import {
	mkdtempSync,
	mkdirSync,
	openSync,
	closeSync,
	writeFileSync,
	readFileSync,
	readlinkSync,
	existsSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { commandExists, configureRustBuildEnv } from "./rust-build-env.mjs";

const script = fileURLToPath(import.meta.url);
const coverage = process.argv.includes("--coverage");
const inside = process.argv.includes("--inside");
if (process.platform !== "linux") {
	console.error(
		"Native window acceptance currently requires Linux/X11; Windows/macOS need their own native run.",
	);
	process.exit(1);
}

const env = configureRustBuildEnv(process.env, { requireTools: true }).env;
if (!inside) {
	for (const tool of [
		"xvfb-run",
		"Xvfb",
		"openbox",
		"dbus-run-session",
		"xprop",
		"unshare",
		"keyctl",
		"python3",
		"pulseaudio",
		"pactl",
		"parec",
	]) {
		if (!commandExists(tool, env)) {
			console.error(
				"Install native window test prerequisites: sudo apt-get install xvfb openbox x11-utils xauth keyutils pulseaudio pulseaudio-utils ffmpeg",
			);
			process.exit(1);
		}
	}
	// Match the absolute helper path used by production, not a PATH shim.
	const ffmpegExecutable = path.join("/usr", "bin", "ffmpeg");
	const ffmpeg = spawnSync(ffmpegExecutable, ["-hide_banner", "-devices"], {
		env,
		encoding: "utf8",
		timeout: 5000,
	});
	if (
		ffmpeg.status !== 0 ||
		!/^\s*D[ E]\s+pulse\b/mu.test(ffmpeg.stdout ?? "")
	) {
		console.error(
			"Native capture tests require /usr/bin/ffmpeg with PulseAudio input support: sudo apt-get install ffmpeg",
		);
		process.exit(1);
	}
	const directory = mkdtempSync(path.join(tmpdir(), "kolboo-window-test-"));
	for (const folder of ["data", "config", "cache", "runtime"])
		mkdirSync(path.join(directory, folder), { mode: 0o700 });
	mkdirSync(path.join(directory, "Downloads"), { mode: 0o700 });
	writeFileSync(
		path.join(directory, "config", "user-dirs.dirs"),
		`XDG_DOWNLOAD_DIR="${path.join(directory, "Downloads")}"\n`,
		{ mode: 0o600 },
	);
	// Native callback tests use ALSA's null PCM, never the operator's microphone.
	writeFileSync(
		path.join(directory, "asound.conf"),
		"ctl.hw { @args [ CARD ] @args.CARD { type string default 0 } type hw card $CARD }\npcm.!default { type null }\npcm.kolboo_alsa_fixture { type null hint { show on description KolbooTestALSA ioid Input } }\n",
	);
	let namespaceRunner = ["unshare", "--user", "--map-current-user", "--"];
	if (env.KOLBOO_NATIVE_USER_NAMESPACE_RUNNER) {
		try {
			namespaceRunner = JSON.parse(env.KOLBOO_NATIVE_USER_NAMESPACE_RUNNER);
		} catch {
			throw new Error("Invalid trusted native user-namespace launcher");
		}
	}
	if (
		!Array.isArray(namespaceRunner) ||
		namespaceRunner.length === 0 ||
		!namespaceRunner.every(
			(argument) => typeof argument === "string" && argument.length > 0,
		)
	)
		throw new Error("Invalid trusted native user-namespace launcher");
	const result = spawnSync(
		"keyctl",
		[
			"session",
			"-",
			...namespaceRunner,
			"xvfb-run",
			"-a",
			"-s",
			"-screen 0 2880x1800x24 -nolisten tcp",
			"dbus-run-session",
			"--",
			// Set the synthetic session type after the CI sudo environment filter.
			"env",
			"XDG_SESSION_TYPE=x11",
			process.execPath,
			script,
			"--inside",
			...(coverage ? ["--coverage"] : []),
		],
		{
			stdio: "inherit",
			env: {
				...env,
				KOLBOO_NATIVE_PARENT_USER_NAMESPACE: readlinkSync("/proc/self/ns/user"),
				KOLBOO_NATIVE_EXPECTED_UID: String(process.getuid()),
				KOLBOO_NATIVE_EXPECTED_GID: String(process.getgid()),
				XDG_DATA_HOME: path.join(directory, "data"),
				XDG_CONFIG_HOME: path.join(directory, "config"),
				XDG_CACHE_HOME: path.join(directory, "cache"),
				XDG_RUNTIME_DIR: path.join(directory, "runtime"),
				GNOME_KEYRING_CONTROL: path.join(directory, "runtime", "keyring"),
				KOLBOO_NATIVE_WINDOW_TEST: "1",
				KOLBOO_NATIVE_WINDOW_DIRECTORY: directory,
				ALSA_CONFIG_PATH: path.join(directory, "asound.conf"),
				PULSE_SERVER: `unix:${path.join(directory, "runtime", "pulse-test")}`,
				NO_AT_BRIDGE: "1",
				GDK_BACKEND: "x11",
				WINIT_UNIX_BACKEND: "x11",
				GDK_SCALE: "1",
				GDK_DPI_SCALE: "1",
				WAYLAND_DISPLAY: "",
				GTK_MODULES: "",
				GTK_A11Y: "none",
			},
		},
	);
	console.log(`Native window test artifacts: ${directory}`);
	if (
		result.status === 0 &&
		!existsSync(path.join(directory, "namespace-ready"))
	)
		throw new Error(
			"The native launcher did not enter the isolated test fixture",
		);
	process.exit(result.status ?? 1);
}

if (
	readlinkSync("/proc/self/ns/user") ===
		env.KOLBOO_NATIVE_PARENT_USER_NAMESPACE ||
	String(process.getuid()) !== env.KOLBOO_NATIVE_EXPECTED_UID ||
	String(process.getgid()) !== env.KOLBOO_NATIVE_EXPECTED_GID
)
	throw new Error(
		"Native tests require a private user namespace and the original runner UID/GID",
	);
writeFileSync(
	path.join(env.KOLBOO_NATIVE_WINDOW_DIRECTORY, "namespace-ready"),
	"verified\n",
	{ mode: 0o600 },
);

const manager = spawn("openbox", ["--sm-disable"], {
	env,
	stdio: ["ignore", "ignore", "inherit"],
});
const pulse = spawn(
	"pulseaudio",
	[
		"--daemonize=no",
		"--use-pid-file=no",
		"--exit-idle-time=-1",
		"--disable-shm=yes",
		"-n",
		`--load=module-native-protocol-unix socket=${path.join(env.XDG_RUNTIME_DIR, "pulse-test")} auth-anonymous=1`,
		"--load=module-null-source source_name=kolboo_test_a description=KolbooTestA",
		"--load=module-null-source source_name=kolboo_test_b description=KolbooTestB",
		"--load=module-null-sink sink_name=kolboo_test_output",
	],
	{ env, stdio: ["ignore", "ignore", "inherit"] },
);
try {
	const pulseDeadline = Date.now() + 10000;
	while (spawnSync("pactl", ["info"], { env, stdio: "ignore" }).status !== 0) {
		if (pulse.exitCode !== null || Date.now() >= pulseDeadline)
			throw new Error("Isolated sound server did not start");
		await new Promise((resolve) => setTimeout(resolve, 30));
	}
	const deadline = Date.now() + 10000;
	for (;;) {
		const probe = spawnSync("xprop", ["-root", "_NET_SUPPORTING_WM_CHECK"], {
			env,
			encoding: "utf8",
		});
		if (probe.status === 0 && probe.stdout.includes("window id #")) break;
		if (manager.exitCode !== null || Date.now() >= deadline)
			throw new Error("Isolated window manager did not start");
		await new Promise((resolve) => setTimeout(resolve, 30));
	}
	const args = coverage
		? ["llvm-cov", "--no-report", "--lib"]
		: ["test", "--lib"];
	args.push(
		"--manifest-path",
		"src-tauri/Cargo.toml",
		"--",
		"--ignored",
		"--exact",
		"bootstrap::main_window::tests::native_window_manager_integration",
		"--test-threads=1",
		"--nocapture",
	);
	const result = spawnSync("cargo", args, {
		env,
		stdio: "inherit",
		timeout: 180000,
	});
	process.exitCode = result.status ?? 1;
	if (coverage && process.exitCode === 0) {
		// Exercise the real production startup call as well as the minimal native
		// harness. Network is unavailable and both D-Bus/data are isolated. Run
		// from the fixture directory so main.rs cannot load developer .env files.
		const directory = env.KOLBOO_NATIVE_WINDOW_DIRECTORY;
		const data = path.join(env.XDG_DATA_HOME, "com.kolboo.app");
		mkdirSync(data, { recursive: true });
		writeFileSync(
			path.join(data, "settings.json"),
			JSON.stringify({
				settings_guide_state: "completed",
				main_window_show_on_launch: true,
				main_window_close_behavior: "exit_program",
			}),
		);
		const nativeRunEnv = {
			...env,
			CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER:
				env.KOLBOO_NATIVE_WINDOW_RUNNER ??
				"unshare --user --map-current-user --net --",
		};
		// CLI initialization must not require a main window or an account. Both
		// cases execute the actual binary in the same private offline fixture.
		for (const [cliArgs, expectedCode] of [
			[["settings", "get", "--key", "main_window_show_on_launch"], 0],
			[["--"], 2],
		]) {
			const cli = spawnSync(
				"cargo",
				[
					"llvm-cov",
					"run",
					"--no-report",
					"--bin",
					"kolboo",
					"--manifest-path",
					path.resolve("src-tauri/Cargo.toml"),
					"--",
					...cliArgs,
				],
				{
					env: nativeRunEnv,
					cwd: directory,
					encoding: "utf8",
					timeout: 120000,
				},
			);
			if (cli.status !== expectedCode)
				throw new Error(`Offline CLI ${cliArgs[0]} returned ${cli.status}`);
			const start = cli.stdout.search(/\{\s*"success"\s*:/u);
			if (start < 0)
				throw new Error("Offline CLI omitted its structured result");
			const response = JSON.parse(cli.stdout.slice(start));
			if (
				response.success !== (expectedCode === 0) ||
				response.code !== expectedCode
			)
				throw new Error("Offline CLI result did not match its exit status");
			if (expectedCode === 0 && response.data?.value !== true)
				throw new Error("Offline CLI did not read the persisted setting");
			if (expectedCode === 2 && !response.message?.includes("no subcommand"))
				throw new Error(
					"Empty CLI invocation did not explain the missing subcommand",
				);
		}
		// A malformed non-secret setting must produce doctor diagnostics without
		// preventing ordinary GUI startup and clean shutdown.
		const startupSettings = JSON.parse(
			readFileSync(path.join(data, "settings.json"), "utf8"),
		);
		startupSettings.quick_ask_hold_hotkey = 7;
		writeFileSync(
			path.join(data, "settings.json"),
			JSON.stringify(startupSettings),
		);
		const log = openSync(path.join(directory, "startup.log"), "w");
		const startup = spawn(
			"cargo",
			[
				"llvm-cov",
				"run",
				"--no-report",
				"--bin",
				"kolboo",
				"--manifest-path",
				path.resolve("src-tauri/Cargo.toml"),
			],
			{
				env: nativeRunEnv,
				cwd: directory,
				stdio: ["ignore", log, log],
			},
		);
		closeSync(log);
		const closed = new Promise((resolve, reject) => {
			startup.once("exit", resolve);
			startup.once("error", reject);
		});
		let exitTimer;
		let smoke;
		try {
			smoke = spawn(
				"python3",
				[path.join(path.dirname(script), "window-native-smoke.py")],
				{ env, stdio: "inherit" },
			);
			const checked = new Promise((resolve, reject) => {
				smoke.once("exit", resolve);
				smoke.once("error", reject);
			});
			const failedStartup = closed.then((status) => {
				if (status !== 0) {
					// This log belongs to the synthetic offline app, not the user's
					// desktop/data. Keep CI failures diagnosable after its VM is gone.
					console.error(
						readFileSync(path.join(directory, "startup.log"), "utf8")
							.split("\n")
							.slice(-80)
							.join("\n"),
					);
					throw new Error(
						`Native startup exited with ${status}; see ${path.join(directory, "startup.log")}`,
					);
				}
				// Successful exit follows Python's close request. Wait for its
				// assertions too, rather than masking a failed geometry check.
				return checked;
			});
			if ((await Promise.race([checked, failedStartup])) !== 0)
				throw new Error(
					`Native startup check failed; see ${path.join(directory, "startup.log")}`,
				);
			const exited = await Promise.race([
				closed,
				new Promise((_, reject) => {
					exitTimer = setTimeout(
						() => reject(new Error("Native app did not exit after closing")),
						10000,
					);
				}),
			]);
			if (exited !== 0) throw new Error(`Native startup exited with ${exited}`);
			const checkpoint = JSON.parse(
				readFileSync(path.join(data, "diagnostics", "state.json"), "utf8"),
			);
			if (
				checkpoint.phase !== "idle" ||
				checkpoint.event.kind !== "shutdown" ||
				checkpoint.clean_shutdown !== true
			)
				throw new Error(
					"Orderly startup/exit must persist an idle, clean checkpoint",
				);
			if (
				!readFileSync(path.join(directory, "startup.log"), "utf8").includes(
					"Settings doctor: found",
				)
			)
				throw new Error("Malformed private-fixture setting was not diagnosed");
		} finally {
			clearTimeout(exitTimer);
			if (smoke && smoke.exitCode === null) smoke.kill("SIGTERM");
			if (startup.exitCode === null) startup.kill("SIGTERM");
		}
	}
} finally {
	pulse.kill("SIGTERM");
	manager.kill("SIGTERM");
}
