import AppKit
import SwiftUI

private final class WindowObserverView: NSView {
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard let window else { return }
        window.titlebarSeparatorStyle = .none
        window.titlebarAppearsTransparent = true
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}

private struct QLWindowChromeConfigurator: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        WindowObserverView()
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        guard let window = nsView.window else { return }
        if window.titlebarSeparatorStyle != .none {
            window.titlebarSeparatorStyle = .none
        }
        if !window.titlebarAppearsTransparent {
            window.titlebarAppearsTransparent = true
        }
    }
}

private final class PassthroughVisualEffectView: NSVisualEffectView {
    override func hitTest(_ point: NSPoint) -> NSView? {
        nil
    }
}

public struct QLMaskedVisualEffectView: NSViewRepresentable {
    public let material: NSVisualEffectView.Material
    public let solidTopFraction: Double
    public let curveExponent: Double

    public final class Coordinator {
        var lastMaterial: NSVisualEffectView.Material?
        var lastSolidTopFraction: Double?
        var lastCurveExponent: Double?
    }

    public init(
        material: NSVisualEffectView.Material,
        solidTopFraction: Double,
        curveExponent: Double
    ) {
        self.material = material
        self.solidTopFraction = solidTopFraction
        self.curveExponent = curveExponent
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeNSView(context: Context) -> NSVisualEffectView {
        let view = PassthroughVisualEffectView()
        view.blendingMode = .withinWindow
        view.state = .followsWindowActiveState
        applyConfiguration(to: view, coordinator: context.coordinator)
        return view
    }

    public func updateNSView(_ nsView: NSVisualEffectView, context: Context) {
        nsView.blendingMode = .withinWindow
        nsView.state = .followsWindowActiveState
        applyConfiguration(to: nsView, coordinator: context.coordinator)
    }

    private func applyConfiguration(to view: NSVisualEffectView, coordinator: Coordinator) {
        if coordinator.lastMaterial != material {
            view.material = material
            coordinator.lastMaterial = material
        }
        if view.maskImage == nil
            || coordinator.lastSolidTopFraction != solidTopFraction
            || coordinator.lastCurveExponent != curveExponent {
            view.maskImage = Self.makeTopFadeMaskImage(
                solidTopFraction: solidTopFraction,
                exponent: curveExponent
            )
            coordinator.lastSolidTopFraction = solidTopFraction
            coordinator.lastCurveExponent = curveExponent
        }
    }

    public static func makeTopFadeMaskImage(
        solidTopFraction: Double,
        exponent: Double
    ) -> NSImage? {
        let width = 1
        let height = 256
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let clampedStart = min(max(solidTopFraction, 0.0), 0.99)
        let span = max(0.0001, 1.0 - clampedStart)

        for row in 0..<height {
            let t = Double(row) / Double(height - 1)
            let alpha: Double
            if t <= clampedStart {
                alpha = 1.0
            } else {
                let u = min(1.0, max(0.0, (t - clampedStart) / span))
                let cosine = 0.5 * (1.0 + cos(.pi * u))
                alpha = pow(cosine, exponent)
            }
            pixels[row * 4 + 3] = UInt8((alpha * 255.0).rounded())
        }

        let data = Data(pixels)
        guard let provider = CGDataProvider(data: data as CFData),
              let cgImage = CGImage(
                width: width,
                height: height,
                bitsPerComponent: 8,
                bitsPerPixel: 32,
                bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                provider: provider,
                decode: nil,
                shouldInterpolate: true,
                intent: .defaultIntent
              ) else {
            return nil
        }

        let image = NSImage(cgImage: cgImage, size: NSSize(width: 1, height: 128))
        image.capInsets = NSEdgeInsetsZero
        image.resizingMode = .stretch
        return image
    }
}

public struct QLTopProgressiveBlurBar: View {
    let height: CGFloat

    public init(height: CGFloat = 88) {
        self.height = height
    }

    public var body: some View {
        ZStack(alignment: .top) {
            QLMaskedVisualEffectView(
                material: .headerView,
                solidTopFraction: 0.18,
                curveExponent: 1.7
            )
            .frame(height: height)

            QLMaskedVisualEffectView(
                material: .titlebar,
                solidTopFraction: 0.24,
                curveExponent: 1.6
            )
            .frame(height: height * 0.68)

            LinearGradient(
                stops: [
                    .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.72), location: 0.0),
                    .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.54), location: 0.24),
                    .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.32), location: 0.48),
                    .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.14), location: 0.70),
                    .init(color: Color(nsColor: .windowBackgroundColor).opacity(0.03), location: 0.86),
                    .init(color: .clear, location: 1.0)
                ],
                startPoint: .top,
                endPoint: .bottom
            )
            .frame(height: height)
        }
        .frame(height: height, alignment: .top)
        .ignoresSafeArea(edges: .top)
        .allowsHitTesting(false)
    }
}

public struct QLTopProgressiveBlurModifier: ViewModifier {
    let height: CGFloat
    @State private var scrollProgress: CGFloat = 0

    public func body(content: Content) -> some View {
        if #available(macOS 15.0, *) {
            scrollEdgeConfigured(content)
                .onScrollGeometryChange(for: CGFloat.self) { geo in
                    max(0, geo.contentOffset.y + geo.contentInsets.top)
                } action: { _, offset in
                    let next = min(1, max(0, offset / 24))
                    if abs(next - scrollProgress) > 0.01 {
                        scrollProgress = next
                    }
                }
                .overlay(alignment: .top) {
                    QLTopProgressiveBlurBar(height: height)
                        .opacity(scrollProgress)
                }
        } else {
            content.overlay(alignment: .top) {
                QLTopProgressiveBlurBar(height: height)
            }
        }
    }

    @ViewBuilder
    private func scrollEdgeConfigured(_ content: Content) -> some View {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            content.scrollEdgeEffectHidden(true, for: .top)
        } else {
            content
        }
        #else
        content
        #endif
    }
}

public struct QLSeamlessTitlebarModifier: ViewModifier {
    public func body(content: Content) -> some View {
        let base = content.background(QLWindowChromeConfigurator())
        if #available(macOS 15.0, *) {
            base.toolbarBackgroundVisibility(.hidden, for: .windowToolbar)
        } else {
            base.toolbarBackground(.hidden, for: .windowToolbar)
        }
    }
}

public extension View {
    func qlTopProgressiveBlur(height: CGFloat = 88) -> some View {
        modifier(QLTopProgressiveBlurModifier(height: height))
    }

    func qlSeamlessTitlebar() -> some View {
        modifier(QLSeamlessTitlebarModifier())
    }
}
