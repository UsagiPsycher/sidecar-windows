import AppKit
import SwiftUI

/// UI state. Only touched on the main thread.
final class HostModel: ObservableObject {
    @Published var pin = "------"
    @Published var clientName: String?
    @Published var displayDescription: String?
    @Published var rttMs: Double = 0
    @Published var droppedFrames: UInt64 = 0
    @Published var networkState = "starting"
    @Published var screenRecordingAllowed = false
    @Published var accessibilityAllowed = false
    @Published var acceptingConnections = true
    @Published var mainDisplay = false
    @Published var trusted: [String: String] = [:]
    @Published var lastEndReason: String?
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    let model = HostModel()
    lazy var controller = HostController(model: model)

    func applicationDidFinishLaunching(_ notification: Notification) {
        controller.start()
    }

    func applicationWillTerminate(_ notification: Notification) {
        controller.stop()
    }
}

@main
struct SidecarWindowsHostApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var delegate

    var body: some Scene {
        MenuBarExtra {
            MenuView(model: delegate.model, controller: delegate.controller)
        } label: {
            MenuBarIcon(model: delegate.model)
        }
        .menuBarExtraStyle(.window)
    }
}

struct MenuBarIcon: View {
    @ObservedObject var model: HostModel

    var body: some View {
        Image(systemName: model.clientName == nil ? "rectangle.on.rectangle" : "rectangle.fill.on.rectangle.fill")
    }
}

struct MenuView: View {
    @ObservedObject var model: HostModel
    let controller: HostController

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let client = model.clientName {
                VStack(alignment: .leading, spacing: 2) {
                    Text(client).font(.headline)
                    Text(model.displayDescription ?? "Setting up the display…").foregroundStyle(.secondary)
                    Text(String(format: "%.1f ms · %llu dropped", model.rttMs, model.droppedFrames))
                        .font(.caption).foregroundStyle(.secondary).monospacedDigit()
                }
                Toggle("Main display", isOn: Binding(
                    get: { model.mainDisplay },
                    set: { model.mainDisplay = $0; controller.setMainDisplay($0) }))
                    .help("Put the menu bar and the Dock on the PC window")
                Button("Disconnect") { controller.disconnect() }
            } else {
                Text(model.acceptingConnections ? "Waiting for a PC" : "Not accepting connections").font(.headline)
                VStack(alignment: .leading, spacing: 2) {
                    Text("PIN").font(.caption).foregroundStyle(.secondary)
                    HStack {
                        Text(model.pin).font(.system(size: 28, weight: .semibold, design: .monospaced)).textSelection(.enabled)
                        Spacer()
                        Button {
                            controller.newPin()
                        } label: { Image(systemName: "arrow.clockwise") }
                            .buttonStyle(.borderless)
                            .help("New PIN")
                    }
                }
                .help("Type it on the PC the first time it connects")
            }

            if !model.screenRecordingAllowed || !model.accessibilityAllowed {
                Divider()
                if !model.screenRecordingAllowed {
                    PermissionRow(title: "Screen Recording", help: "Needed to send the display to the PC") {
                        Permissions.requestScreenRecording()
                        openPrivacy("Privacy_ScreenCapture")
                    }
                }
                if !model.accessibilityAllowed {
                    PermissionRow(title: "Accessibility", help: "Needed for the PC's mouse and keyboard") {
                        Permissions.requestAccessibility()
                        openPrivacy("Privacy_Accessibility")
                    }
                }
                Button("Check again") { controller.refreshPermissions() }.buttonStyle(.link)
            }

            if !model.trusted.isEmpty {
                Divider()
                Text("Known PCs").font(.caption).foregroundStyle(.secondary)
                ForEach(model.trusted.sorted(by: { $0.value < $1.value }), id: \.key) { id, name in
                    HStack {
                        Text(name)
                        Spacer()
                        Button("Forget") { controller.forget(clientId: id) }.buttonStyle(.link)
                    }
                }
            }

            Divider()
            Toggle("Accept connections", isOn: Binding(
                get: { model.acceptingConnections },
                set: { model.acceptingConnections = $0; controller.setAcceptingConnections($0) }))
            Button("Quit") { NSApp.terminate(nil) }
        }
        .padding(14)
        .frame(width: 280)
        .onAppear { controller.refreshPermissions() }
    }

    private func openPrivacy(_ anchor: String) {
        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(anchor)") {
            NSWorkspace.shared.open(url)
        }
    }
}

struct PermissionRow: View {
    let title: String
    let help: String
    let action: () -> Void

    var body: some View {
        HStack {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.yellow)
            Text(title)
            Spacer()
            Button("Allow…", action: action)
        }
        .help(help)
    }
}
