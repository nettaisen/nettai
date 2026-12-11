"""Self-play training and export for nettai's Hybrid AI (`nettai-hybrid-ai`).

Uses the Rust `nettai_gym.HybridPool` collector/evaluator and exports `.safetensors`
weights read directly by `nettai_training::net::HybridNet`.
"""
