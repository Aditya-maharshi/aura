import type { Metadata } from "next";
import "./globals.css";

export const metadata: Metadata = {
  title: "AURA — Real-Time Voice Room",
  description: "Low-latency voice room for up to 3 humans and AURA.",
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html lang="en">
      <body className="antialiased selection:bg-[#46C9F5]/30 selection:text-[#F5F7FA]">
        {children}
      </body>
    </html>
  );
}
