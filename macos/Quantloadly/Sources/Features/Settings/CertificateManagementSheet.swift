import SwiftUI

public struct CertificateManagementSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Bindable var vm: AppViewModel
    @State private var pendingRevoke: DevelopmentCertificateDTO?

    public init(vm: AppViewModel) {
        self.vm = vm
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: QLSpacing.lg) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Development Certificates")
                        .font(QLType.sectionTitle)
                    if let account = vm.selectedAppleId {
                        Text(vm.redact(account))
                            .font(QLType.captionMono)
                            .foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if vm.isLoadingCertificates {
                    ProgressView().controlSize(.small)
                }
                Button("Reload") {
                    Task { await vm.loadCertificates() }
                }
                .disabled(vm.isLoadingCertificates || vm.selectedAppleId == nil)
                Button("Done") { dismiss() }
                    .keyboardShortcut(.cancelAction)
            }

            if vm.developmentCertificates.isEmpty {
                VStack(spacing: QLSpacing.sm) {
                    Text(vm.isLoadingCertificates
                         ? String(localized: "Loading certificates…")
                         : String(localized: "No development certificates found for this team."))
                        .font(QLType.body)
                        .foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, minHeight: 160)
            } else {
                List(vm.developmentCertificates) { cert in
                    HStack(spacing: QLSpacing.md) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(cert.name)
                                .font(QLType.body)
                            HStack(spacing: QLSpacing.sm) {
                                Text(cert.serialNumber)
                                    .font(QLType.captionMono)
                                    .foregroundStyle(.secondary)
                                if let machine = cert.machineName, !machine.isEmpty {
                                    Text("· \(machine)")
                                        .font(QLType.caption)
                                        .foregroundStyle(.secondary)
                                }
                                if let expires = cert.expirationDate, !expires.isEmpty {
                                    Text("· Expires \(expires)")
                                        .font(QLType.caption)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                        Spacer()
                        Button("Revoke…", role: .destructive) {
                            pendingRevoke = cert
                        }
                        .disabled(vm.isLoadingCertificates)
                    }
                    .padding(.vertical, QLSpacing.xs)
                }
                .frame(minHeight: 180)
            }
        }
        .padding(QLSpacing.xl)
        .frame(width: 560, height: 360)
        .confirmationDialog(
            "Revoke development certificate?",
            isPresented: Binding(
                get: { pendingRevoke != nil },
                set: { if !$0 { pendingRevoke = nil } }
            ),
            presenting: pendingRevoke
        ) { cert in
            Button("Revoke Certificate", role: .destructive) {
                pendingRevoke = nil
                Task { await vm.revokeCertificate(serialNumber: cert.serialNumber) }
            }
        } message: { cert in
            Text("Revoke \(cert.name) (\(cert.serialNumber))? Apps signed with this certificate may stop opening until re-signed.")
        }
    }
}
