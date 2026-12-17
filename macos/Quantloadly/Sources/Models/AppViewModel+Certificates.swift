import Foundation

extension AppViewModel {
    public func openCertificateManager() {
        showCertificateManagerSheet = true
        Task { await loadCertificates() }
    }

    public func loadCertificates() async {
        guard !isLoadingCertificates else { return }
        developmentCertificates = []
        certificateOwner = nil
        let team = selectedTeamID
        guard let client, let account = selectedAppleId else {
            return
        }
        guard settings.remoteConsentAccepted else {
            errorBanner = String(localized: "Allow Remote Anisette in Settings to manage development certificates")
            return
        }
        isLoadingCertificates = true
        defer { isLoadingCertificates = false }
        do {
            let certs = try await client.listCertificates(appleId: account, teamId: team)
            guard account == selectedAppleId, team == selectedTeamID else { return }
            certificateOwner = (account, team)
            developmentCertificates = certs
        } catch {
            guard account == selectedAppleId, team == selectedTeamID else { return }
            errorBanner = error.localizedDescription
        }
    }

    @discardableResult
    public func revokeCertificate(serialNumber: String) async -> Bool {
        guard let client, let account = selectedAppleId, !isLoadingCertificates,
              settings.remoteConsentAccepted, let owner = certificateOwner,
              owner.account == account, owner.team == selectedTeamID,
              developmentCertificates.contains(where: { $0.serialNumber == serialNumber }) else { return false }
        isLoadingCertificates = true
        defer { isLoadingCertificates = false }
        do {
            try await client.revokeCertificate(
                appleId: account,
                teamId: owner.team,
                serialNumber: serialNumber,
                confirmed: true
            )
            appendLog("Revoked Apple Development certificate")
            developmentCertificates.removeAll { $0.serialNumber == serialNumber }
            return true
        } catch {
            errorBanner = error.localizedDescription
            return false
        }
    }
}
