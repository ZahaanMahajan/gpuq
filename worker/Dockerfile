FROM nvidia/cuda:12.4.1-cudnn-runtime-ubuntu22.04
ENV DEBIAN_FRONTEND=noninteractive PYTHONUNBUFFERED=1 PIP_NO_CACHE_DIR=1 HF_HOME=/models \
    PYTHONPATH=/app/src PYTORCH_CUDA_ALLOC_CONF=expandable_segments:True
RUN apt-get update && apt-get install -y --no-install-recommends \
    python3 python3-pip python3-venv ffmpeg espeak-ng libsndfile1 \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 1000 worker && mkdir -p /models /data && chown worker /models /data
WORKDIR /app
RUN pip3 install --upgrade pip && \
    pip3 install --index-url https://download.pytorch.org/whl/cu124 torch torchvision torchaudio
COPY requirements.txt ./
RUN pip3 install -r requirements.txt && \
    python3 -m spacy download en_core_web_sm
COPY src ./src
USER worker
CMD ["python3", "-m", "gpuq_worker.main"]
